//! B25, private Reference history + display. Source fields from B14 history.rs,
//! display.rs and ft8rs 7271a73 decode/experiment/neural/reference/mod.rs.
//! Previous observations supply priors only. No previous callback or its
//! monotonic clock is replayed as a fresh observation.
use super::*;
use serde::{Deserialize, Serialize};

type Position = [f64; 4];
fn position(p: Peak) -> Position {
    [p.origin, p.f, p.dt, p.score]
}
fn peak([origin, f, dt, score]: Position) -> Peak {
    Peak {
        origin,
        f,
        dt,
        score,
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedHit {
    p: Position,
    #[serde(with = "crate::stream::fixed_array")]
    bits: Word,
    row: StreamDecodedMessage,
    method: String,
    pass: usize,
    sent: bool,
}
impl SavedHit {
    fn from_hit(h: &Hit) -> Self {
        Self {
            p: position(h.p),
            bits: h.bits,
            row: h.row.clone(),
            method: h.method.into(),
            pass: h.pass,
            sent: h.sent,
        }
    }
    fn load(self) -> Result<Hit, String> {
        // These tags are retained for the duplicate/context guards. Never
        // intern arbitrary strings from an imported checkpoint.
        let method = [
            "BP",
            "OSD",
            "OSD3",
            "OSD_BP",
            "BP_AP",
            "BP_CTX",
            "OSD_AP",
            "OSD_CTX",
            "OSD3_CTX",
            "BP_CLASSIC",
            "BP_ERASE",
            "OSD_ERASE",
            "REPEAT",
            "gate_blind",
            "reference_blind",
            "plus_blind",
            "jtdx_blind",
            "ft8_ldpc/fms",
            "ft8_ldpc/pb_osd",
            "ft8_ldpc/wu2007",
            "ft8_ldpc/wu_refined",
        ]
        .into_iter()
        .find(|m| *m == self.method.as_str())
        .ok_or("unknown Reference method")?;
        if self.bits.iter().any(|&b| b > 1)
            || get_ft8_tones_from_codeword(&self.bits) != self.row.itone
        {
            return Err("invalid Reference codeword".into());
        }
        Ok(Hit {
            p: peak(self.p),
            bits: self.bits,
            row: self.row,
            method,
            pass: self.pass,
            sent: self.sent,
            site: crate::lineage::Site::reference("history", method, self.pass, 0),
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    time: String,
    hits: Vec<SavedHit>,
    failed: Vec<(usize, CandidateKey, Position, f64, Vec<f32>)>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frozen {
    slots: Vec<Record>,
    calls: Vec<((usize, usize), String)>,
}
impl Receiver {
    pub(in super::super) fn checkpoint(&self) -> Result<String, String> {
        let mut calls: Vec<_> = self
            .display
            .0
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        calls.sort_unstable_by_key(|x| x.0);
        let slots = self
            .history
            .iter()
            .map(|h| Record {
                time: h.time.format(),
                hits: h.hits.iter().map(SavedHit::from_hit).collect(),
                failed: h
                    .failed
                    .iter()
                    .map(|w| (w.sic_calls, w.key, position(w.p), w.ee, w.soft.clone()))
                    .collect(),
            })
            .collect();
        serde_json::to_string(&Frozen { slots, calls }).map_err(|e| e.to_string())
    }
    pub(in super::super) fn restore(&mut self, data: &str) -> Result<(), String> {
        let state: Frozen = serde_json::from_str(data).map_err(|e| e.to_string())?;
        if state.slots.len() > 12 {
            return Err("excess Reference history".into());
        }
        let mut history = Vec::with_capacity(state.slots.len());
        for x in state.slots {
            if x.failed.len() > 256 || x.failed.iter().any(|w| w.4.len() != 174) {
                return Err("invalid Reference soft frame".into());
            }
            history.push(History {
                time: SlotTimestamp::parse(&x.time)?,
                hits: x
                    .hits
                    .into_iter()
                    .map(SavedHit::load)
                    .collect::<Result<_, _>>()?,
                failed: x
                    .failed
                    .into_iter()
                    .map(|(sic_calls, key, p, ee, soft)| Weak {
                        sic_calls,
                        key,
                        p: peak(p),
                        ee,
                        soft,
                    })
                    .collect(),
            });
        }
        let mut display = display::Display::default();
        for ((width, k), call) in state.calls {
            if !matches!(width, 10 | 12 | 22)
                || k >= 1 << width
                || display.0.insert((width, k), call).is_some()
            {
                return Err("invalid Reference display key".into());
            }
        }
        self.display = display;
        self.history = history;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn b25_reference_history_code_and_float_roundtrip() {
    let mut bits = [0; 174];
    bits[17] = 1;
    let h = SavedHit {
        p: [0., 1471.640625, -0.0, 0.75],
        bits,
        row: StreamDecodedMessage {
            freq: 1471.640625,
            dt: -0.0,
            msg: String::new(),
            snr: -23.,
            sync: 0.75,
            itone: get_ft8_tones_from_codeword(&bits),
        },
        method: "OSD3_CTX".into(),
        pass: 4,
        sent: true,
    };
    let wire = serde_json::to_string(&h).unwrap();
    let mut loaded: SavedHit = serde_json::from_str(&wire).unwrap();
    loaded.bits[17] = 2;
    assert!(loaded.load().is_err());
    let hit = serde_json::from_str::<SavedHit>(&wire)
        .unwrap()
        .load()
        .unwrap();
    assert_eq!(hit.p.dt.to_bits(), (-0f64).to_bits());
    assert!(hit.sent && hit.ctx());
    assert_eq!(
        wire,
        serde_json::to_string(&SavedHit::from_hit(&hit)).unwrap()
    );
}
