//! B25 slot-boundary adapter for ft8rs 7271a73 lib_wsjtx_plus/session.rs.
//! The committed session owns all cross-slot state. Working buffers from
//! N41/N47/N50 have already been released when this checkpoint is taken.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    by22: Vec<String>,
    by12: Vec<Option<String>>,
    by10: Vec<Option<String>>,
}
impl Book {
    fn read(b: &HashCallBook) -> Self {
        Self {
            by22: b.get_calls(),
            by12: (0..4096).map(|i| b.lookup12(i)).collect(),
            by10: (0..1024).map(|i| b.lookup10(i)).collect(),
        }
    }

    // Public APIs only. Recreate insertion order, then replay each shorter
    // table's last writer. A short hash write also assigns its parent hash.
    // Reject unrepresentable histories instead of dropping any collision.
    fn restore(self) -> Result<HashCallBook, String> {
        let b = HashCallBook::new();
        for call in self
            .by22
            .iter()
            .rev()
            .chain(self.by12.iter().flatten())
            .chain(self.by10.iter().flatten())
        {
            b.save(call);
        }
        let check = Self::read(&b);
        if self.by22 != check.by22 || self.by12 != check.by12 || self.by10 != check.by10 {
            return Err("Plus hash table mismatch, restore from an earlier checkpoint".into());
        }
        Ok(b)
    }
}

#[derive(Serialize, Deserialize)]
struct Seed(
    #[serde(with = "crate::stream::fixed_array")] [u8; AP_MSG_LEN],
    f64,
    f64,
);
fn save_seeds(rows: &[A7SaveEntry]) -> Vec<Seed> {
    rows.iter()
        .map(|x| Seed(x.msg0.bytes, x.dt0, x.f0))
        .collect()
}
fn load_seeds(rows: Vec<Seed>) -> Vec<A7SaveEntry> {
    rows.into_iter()
        .map(|Seed(bytes, dt0, f0)| A7SaveEntry {
            msg0: FixedMsg37 { bytes },
            dt0,
            f0,
        })
        .collect()
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Older {
    current: Option<String>,
    previous: Option<String>,
    saved: Option<String>,
    entries: Vec<Seed>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frozen {
    book: Book,
    calls: Vec<String>,
    parity: usize,
    a7: [[Vec<Seed>; 2]; 2],
    older: Option<[Older; 2]>,
    cq: [Option<(String, String)>; 2],
    repeat: Option<Vec<(String, Vec<StreamDecodedMessage>)>>,
}
fn stamp(t: &Option<SlotTimestamp>) -> Option<String> {
    t.as_ref().map(SlotTimestamp::format)
}
fn parse(t: Option<String>) -> Result<Option<SlotTimestamp>, String> {
    t.as_deref().map(SlotTimestamp::parse).transpose()
}

impl History {
    fn freeze(&self, slot_boundary: bool) -> Frozen {
        let s = &self.0;
        let mut calls: Vec<_> = s.regular_hash_calls.iter().cloned().collect();
        calls.sort_unstable();
        Frozen {
            book: Book::read(&s.book),
            calls,
            parity: s.jseq,
            a7: std::array::from_fn(|i| std::array::from_fn(|j| save_seeds(&s.a7[i][j]))),
            older: s.older_a7.as_ref().map(|h| {
                std::array::from_fn(|i| Older {
                    current: stamp(&h[i].current_time),
                    previous: stamp(&h[i].previous_time),
                    saved: stamp(&h[i].older.timestamp),
                    entries: save_seeds(&h[i].older.entries),
                })
            }),
            cq: std::array::from_fn(|i| {
                s.cq_history[i]
                    .as_ref()
                    .filter(|_| slot_boundary)
                    .map(|(t, c)| (t.format(), c.b25_save()))
            }),
            repeat: s
                .repeat_history
                .as_ref()
                .filter(|_| slot_boundary)
                .map(|h| h.b25_save()),
        }
    }
    pub(crate) fn checkpoint(&self) -> Result<String, String> {
        serde_json::to_string(&self.freeze(true)).map_err(|e| e.to_string())
    }

    // Caller uses a fresh owner and only publishes it after every lane loads.
    pub(crate) fn restore(&mut self, data: &str) -> Result<(), String> {
        let state: Frozen = serde_json::from_str(data).map_err(|e| e.to_string())?;
        self.thaw(state, true)
    }
    fn thaw(&mut self, state: Frozen, slot_boundary: bool) -> Result<(), String> {
        let s = &mut self.0;
        if state.parity > 1
            || state.older.is_some() != s.older_a7.is_some()
            || state.repeat.is_some() != (slot_boundary && s.repeat_history.is_some())
        {
            return Err("incompatible Plus session".into());
        }
        s.jseq = state.parity;
        s.book = state.book.restore()?;
        s.regular_hash_calls = state.calls.into_iter().collect();
        s.a7 = state.a7.map(|half| half.map(load_seeds));
        if let (Some(history), Some(slots)) = (&mut s.older_a7, state.older) {
            for (h, x) in history.iter_mut().zip(slots) {
                h.current_time = parse(x.current)?;
                h.previous_time = parse(x.previous)?;
                h.older = A7Slot {
                    timestamp: parse(x.saved)?,
                    entries: load_seeds(x.entries),
                };
            }
        }
        // Only the final window updates CQ spectra and repeat slots.
        // They must come from the immutable slot checkpoint on an early fork.
        if !slot_boundary {
            if state.cq.iter().any(Option::is_some) {
                return Err("unexpected early CQ state".into());
            }
            return Ok(());
        }
        for (h, slot) in s.cq_history.iter_mut().zip(state.cq) {
            *h = match slot {
                None => None,
                Some((time, data)) => {
                    Some((SlotTimestamp::parse(&time)?, CqSpectrum::b25_load(&data)?))
                }
            };
        }
        if let (Some(h), Some(rows)) = (&mut s.repeat_history, state.repeat) {
            h.b25_load(rows)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn b25_plus_book_and_a7_restore_preserve_exact_lookup_and_order() {
    let mut h = History::new(PlusStages::default());
    for n in (0..240).chain((0..240).rev()) {
        h.0.book.save(&format!("K1Z{n}"));
    }
    h.0.a7[1][0].push(A7SaveEntry {
        msg0: FixedMsg37::from_trimmed("CQ K1ABC FN31"),
        dt0: -0.,
        f0: 1896.,
    });
    let s = h.checkpoint().unwrap();
    let mut copy = History::new(PlusStages::default());
    copy.restore(&s).unwrap();
    assert_eq!(s, copy.checkpoint().unwrap());
    assert_eq!(copy.0.a7[1][0][0].dt0.to_bits(), (-0f64).to_bits());
}

type EarlyResult = (usize, f64, f64, f64, String, f64, Vec<i32>);
// N41 and N47 continuation. The immutable base includes CQ and repeat memory.
// dd0/work are overwritten before they are consumed in both following windows.
// dd1 is the actual post-subtraction result and must be retained for N50.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Early {
    delta: Frozen,
    started: bool,
    seen: Vec<String>,
    merged: Vec<StreamDecodedMessage>,
    results: Vec<EarlyResult>,
}

impl History {
    pub(crate) fn window_state(&self, p: &Pending) -> serde_json::Value {
        let state = &p.0;
        let mut seen: Vec<_> = state.seen.iter().cloned().collect();
        seen.sort_unstable();
        serde_json::to_value(Early {
            delta: self.freeze(false),
            started: state.a7_started,
            seen,
            merged: state.merged.clone(),
            results: state
                .early_results
                .iter()
                .map(|r| {
                    (
                        r.ap_type,
                        r.freq,
                        r.dt,
                        r.snr,
                        r.msg.clone(),
                        r.sync,
                        r.itone.clone(),
                    )
                })
                .collect(),
        })
        .expect("early state")
    }
    pub(crate) fn load_window(
        &mut self,
        utc: &SlotTimestamp,
        data: serde_json::Value,
        late: Option<(Vec<bool>, Vec<f64>)>,
    ) -> Result<Pending, String> {
        let saved: Early = serde_json::from_value(data).map_err(|e| e.to_string())?;
        let mut state = self.0.start_slot_decode();
        state.timestamp = Some(utc.clone());
        state.a7_started = saved.started;
        state.seen = saved.seen.into_iter().collect();
        state.merged = saved.merged;
        for (ap_type, freq, dt, snr, msg, sync, itone) in saved.results {
            if itone.len() != 79 || itone.iter().any(|&t| !(0..=7).contains(&t)) {
                return Err("invalid N41 tones".into());
            }
            state.early_results.push(DecodedMessage {
                ap_type,
                freq,
                dt,
                snr,
                msg,
                sync,
                itone,
            });
        }
        if let Some((used, dd1)) = late {
            if used.len() != state.early_results.len()
                || dd1.len() != NMAX
                || !dd1.iter().all(|x| x.is_finite())
            {
                return Err("invalid N47 subtraction ledger".into());
            }
            state.dd1 = dd1;
            state.early_subtracted = used;
        }
        self.thaw(saved.delta, false)?;
        Ok(Pending(state))
    }
}
impl Pending {
    pub(crate) fn n47(&self) -> (&[bool], &[f64]) {
        (&self.0.early_subtracted, &self.0.dd1)
    }
}

#[cfg(test)]
#[test]
fn b25_n41_n47_restore_preserves_subtraction_and_avoids_a_second_subtraction() {
    let t = SlotTimestamp::parse("230208_140300").unwrap();
    let source = History::new(PlusStages::default());
    let mut pending = Pending(source.0.start_slot_decode());
    pending.0.early_results.push(DecodedMessage {
        ap_type: 0,
        freq: 2200.,
        dt: 0.123,
        snr: -12.,
        msg: "CQ K1ABC FN31".into(),
        sync: 1.25,
        itone: vec![5; 79],
    });
    pending.0.a7_started = true;
    pending.0.seen.insert("CQ K1ABC FN31".into());
    let mut owner = History::new(PlusStages::default());
    let frozen = source.window_state(&pending);
    let restored = owner.load_window(&t, frozen.clone(), None).unwrap();
    assert_eq!(owner.window_state(&restored), frozen);
    let mut residual = vec![0.; NMAX];
    residual[0] = 0.625;
    assert!(owner
        .load_window(&t, frozen.clone(), Some((vec![], residual.clone())))
        .is_err());
    let mut restored = owner
        .load_window(&t, frozen, Some((vec![true], residual)))
        .unwrap();
    assert!(owner.prepare_final(&mut restored.0, &vec![0.; NMAX]));
    assert_eq!(restored.0.work[0], 0.625);
    assert!(restored.0.work[1..].iter().all(|&x| x == 0.));
}
