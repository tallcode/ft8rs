// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/memory.rs
//! Direct, unassisted observations are the only source of hard context.
//! Failed hypotheses may be combined once with fresh channel evidence.
use super::{Peak, SlotTimestamp, StreamDecodedMessage, Weak};

#[derive(Clone)]
pub(super) struct Observation {
    pub row: StreamDecodedMessage,
    pub direct: bool,
}
pub(super) struct Prior {
    pub p: Peak,
    pub bits: [u8; 174],
}
struct Frame {
    time: SlotTimestamp,
    prior: Vec<Prior>,
    cq: Vec<Prior>,
    weak: Vec<Weak>,
}
#[derive(Default)]
pub(super) struct Memory(Vec<Frame>);

pub(super) fn code(tones: &[i32; 79]) -> [u8; 174] {
    std::array::from_fn(|i| {
        let k = i / 3;
        let tone = tones[if k < 29 { k + 7 } else { k + 14 }];
        ([0, 1, 3, 2, 6, 4, 5, 7][tone as usize] >> (2 - i % 3)) & 1
    })
}
impl Memory {
    pub fn record(&mut self, time: &SlotTimestamp, hits: &[Observation], weak: &[Weak]) {
        self.0
            .retain(|f| (1..12).any(|age| f.time.add_seconds(15 * age) == *time));
        let prior = hits
            .iter()
            .filter(|h| h.direct)
            .map(|h| Prior {
                bits: code(&h.row.itone),
                p: Peak {
                    origin: 0.,
                    f: h.row.freq as f32,
                    dt: h.row.dt as f32,
                    score: 1.,
                },
            })
            .collect();
        let mut cells = Vec::<Weak>::new();
        for w in weak {
            if cells.len() >= 256 {
                break;
            }
            if cells
                .iter()
                .any(|c| (c.p.f - w.p.f).abs() < 1. && (c.p.dt - w.p.dt).abs() < 0.04)
            {
                continue;
            }
            cells.push(w.clone())
        }
        self.0.push(Frame {
            time: time.clone(),
            prior,
            cq: vec![],
            weak: cells,
        });
    }
    // CQ-only hypotheses may be tested against a fresh slot, never used as hard
    // AP context. Neither a trial nor a repeat can create another trial.
    pub fn save_trials(&mut self, rows: Vec<StreamDecodedMessage>) {
        if let Some(slot) = self.0.last_mut() {
            slot.cq = rows
                .iter()
                .map(|r| Prior {
                    p: Peak {
                        origin: 0.,
                        f: r.freq as f32,
                        dt: r.dt as f32,
                        score: 0.,
                    },
                    bits: code(&r.itone),
                })
                .collect();
        }
    }
    pub fn trials<'a>(&'a self, t: &'a SlotTimestamp) -> impl Iterator<Item = &'a Prior> {
        self.prior(t).chain(
            self.0
                .iter()
                .rev()
                .filter(move |f| f.time.add_seconds(30) == *t)
                .flat_map(|f| &f.cq),
        )
    }
    pub fn prior<'a>(&'a self, t: &'a SlotTimestamp) -> impl Iterator<Item = &'a Prior> {
        self.0
            .iter()
            .rev()
            .filter(move |f| (1..=6).any(|i| f.time.add_seconds(30 * i) == *t))
            .flat_map(|f| &f.prior)
    }
    pub fn weak<'a>(&'a self, t: &'a SlotTimestamp, p: Peak) -> impl Iterator<Item = &'a Weak> {
        self.0
            .iter()
            .rev()
            .filter(move |f| f.time.add_seconds(30) == *t || f.time.add_seconds(60) == *t)
            .flat_map(|f| &f.weak)
            .filter(move |w| (w.p.f - p.f).abs() < 2.5 && (w.p.dt - p.dt).abs() < 0.12)
    }
}
pub(super) fn same_sender(a: &[i32; 79], b: &[i32; 79]) -> bool {
    let a = code(a);
    let b = code(b);
    match (&a[74..77], &b[74..77]) {
        ([0, 0, 1] | [0, 1, 0], [0, 0, 1] | [0, 1, 0]) => a[29..58] == b[29..58],
        ([1, 0, 0], [1, 0, 0]) => a[12..71] == b[12..71] && (a[70] == 0 || a[..12] == b[..12]),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::genft8::get_ft8_tones_from_codeword;

    #[test]
    fn tones_restore_all_bit_patterns_and_sender_fields() {
        let mut bits = std::array::from_fn(|i| ((i / 3) >> (2 - i % 3)) as u8 & 1);
        bits[74..77].copy_from_slice(&[0, 0, 1]);
        let tones = get_ft8_tones_from_codeword(&bits);
        assert_eq!(code(&tones), bits);
        bits[28] ^= 1;
        assert!(same_sender(&tones, &get_ft8_tones_from_codeword(&bits)));
        bits[29] ^= 1;
        assert!(!same_sender(&tones, &get_ft8_tones_from_codeword(&bits)));
    }

    #[test]
    fn history_excludes_assisted_rows_wrong_parity_and_stale_slots() {
        let mut memory = Memory::default();
        let t = SlotTimestamp::parse("230208_235945").unwrap();
        let at = |seconds| t.add_seconds(seconds);
        let row = |freq, direct| Observation {
            direct,
            row: StreamDecodedMessage {
                freq,
                dt: 0.,
                snr: -20.,
                sync: 1.,
                itone: get_ft8_tones_from_codeword(&[1; 174]),
                msg: String::new(),
            },
        };
        let p = Peak {
            origin: 0.,
            f: 1200.,
            dt: 0.,
            score: 1.,
        };
        let weak = Weak {
            sic_calls: 0,
            p,
            soft: vec![0.; 174],
            ee: 50.,
        };
        memory.record(
            &t,
            &[row(1200., true), row(1250., false)],
            &[weak.clone(), weak],
        );
        memory.save_trials(vec![row(1300., false).row]);
        assert_eq!(memory.trials(&at(30)).count(), 2);
        assert_eq!(memory.trials(&at(60)).count(), 1);
        assert_eq!(memory.trials(&at(15)).count(), 0);
        for age in [-30, 0, 15, 45, 210] {
            assert_eq!(memory.prior(&at(age)).count(), 0);
            assert_eq!(memory.weak(&at(age), p).count(), 0);
        }
        for age in [30, 60, 90, 180] {
            let now = at(age);
            assert_eq!(
                memory.prior(&now).map(|v| v.p.f).collect::<Vec<_>>(),
                [1200.]
            );
            assert_eq!(memory.weak(&now, p).count(), usize::from(age <= 60));
            assert_eq!(memory.weak(&now, Peak { f: 1203., ..p }).count(), 0);
        }
        memory.record(&at(210), &[], &[]);
        assert_eq!(memory.prior(&at(30)).count(), 0);
    }
}

#[path = "checkpoint.rs"]
#[cfg(any(test, feature = "receiver-lab"))]
mod checkpoint;
