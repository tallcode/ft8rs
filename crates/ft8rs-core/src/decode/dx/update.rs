//! A slot-local display ledger. Its output is never a decoder input.
use super::{StreamDecodeProvenance as Source, StreamDecodedMessage as Message};
use crate::decode::hybrid::pursuit::{annotate, parties, tones};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DxStatus {
    Formal,
    Weak,
    Trace,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DxSignal {
    /// Stable only within one timestamp. A higher-quality update replaces the row.
    pub id: u32,
    pub status: DxStatus,
    pub freq: f64,
    pub dt: f64,
    pub snr: Option<f64>,
    /// Empty for a trace. Source markers are never part of this string.
    pub text: String,
    pub provenance: Source,
    #[serde(with = "crate::stream::fixed_array")]
    pub itone: [i32; 79],
    /// Width of a known hashed sender field. None can also mean unavailable.
    pub hash_bits: Option<u8>,
    pub identity_conflict: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DxUpdate {
    pub target: String,
    pub mycall: String,
    pub grid: Option<String>,
    pub tx_parity: Option<u8>,
    /// None closes the slot and advances the receiver clock even during silence.
    pub signal: Option<DxSignal>,
}

pub fn dx_target_sender(row: &Message, target: &str) -> bool {
    let target = target.trim();
    let (sender, _, identity) = parties(row.msg.trim());
    !target.is_empty() && identity != "unknown" && sender.eq_ignore_ascii_case(target)
}

#[derive(Default)]
pub(super) struct Ledger(Vec<Item>);
struct Item {
    anchor: (f64, f64),
    signal: DxSignal,
    rank: u8,
    family: String,
    score: Option<f64>,
}

fn near((f, dt): (f64, f64), row: &DxSignal) -> bool {
    (row.freq - f).abs() <= 3.0 + 1e-9 && (row.dt - dt).abs() <= 0.3 + 1e-9
}

fn same_word(a: &DxSignal, b: &DxSignal) -> bool {
    a.itone != [0; 79] && a.itone == b.itone && (a.dt - b.dt).abs() <= 0.3 + 1e-9
}

impl Ledger {
    pub(super) fn offer(
        &mut self,
        request: &Value,
        mut e: Value,
        source: Source,
    ) -> Option<DxSignal> {
        use DxStatus::*;
        let status = match e["kind"].as_str()? {
            "formal" => Formal,
            "weak" => Weak,
            "trace" => Trace,
            _ => return None,
        };
        let target = request["target"].as_str()?;
        if target.is_empty() || (status != Trace && e["sender"] != target) {
            return None;
        }
        if status != Trace {
            annotate(request, &mut e);
        }
        let metrics = &e["metrics"];
        let mut signal = DxSignal {
            id: 0,
            status,
            freq: e["freq"].as_f64()?,
            dt: e["dt"].as_f64()?,
            text: if status == Trace {
                String::new()
            } else {
                e["text"].as_str()?.to_owned()
            },
            snr: e["snr"].as_f64(),
            provenance: source,
            itone: tones(&e).unwrap_or([0; 79]),
            hash_bits: metrics["sender_hash_bits"].as_u64().map(|n| n as u8),
            identity_conflict: metrics["grid_conflict"] == true
                || metrics["role_conflict"] == true
                || metrics["hash_conflict"] == true,
        };
        let word = signal.itone != [0; 79];
        let rank = match e["identity"].as_str() {
            Some("direct") => 3,
            Some("hash") => 2,
            Some("hint") => 1,
            _ => 0,
        } + 4 * u8::from(word);
        let family = metrics["score_family"]
            .as_str()
            .or_else(|| e["method"].as_str())
            .unwrap_or_default();
        let score = e["score"].as_f64();
        for item in self.0.iter().filter(|i| i.signal.status == Formal) {
            let top = &item.signal;
            if same_word(top, &signal) {
                return None;
            }
            if near((top.freq, top.dt), &signal) {
                // No-tone memory lines carry no evidence against a live codeword.
                if top.itone == [0; 79] && word && status == Weak {
                    continue;
                }
                if status != Formal || (!word && top.itone == [0; 79] && top.text == signal.text) {
                    return None;
                }
            }
        }
        let eligible = |i: &Item| {
            i.signal.status != Formal && (status != Formal || word || i.signal.itone == [0; 79])
        };
        let at = self
            .0
            .iter()
            .position(|i| eligible(i) && same_word(&i.signal, &signal))
            .or_else(|| {
                self.0
                    .iter()
                    .position(|i| eligible(i) && near(i.anchor, &signal))
            });
        if let Some(at) = at {
            let old = &mut self.0[at];
            if status == Trace && old.signal.status == Weak {
                return None;
            }
            if status == old.signal.status
                && !(rank > old.rank
                    || (rank == old.rank
                        && family == old.family
                        && score.zip(old.score).is_some_and(|(a, b)| a > b)))
            {
                return None;
            }
            signal.id = old.signal.id;
            *old = Item {
                anchor: old.anchor,
                signal: signal.clone(),
                rank,
                family: family.to_owned(),
                score,
            };
        } else {
            signal.id = self.0.len() as u32 + 1;
            self.0.push(Item {
                anchor: (signal.freq, signal.dt),
                signal: signal.clone(),
                rank,
                family: family.to_owned(),
                score,
            });
        }
        Some(signal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{
        encode174_91::encode174_91, genft8::get_ft8_tones_from_codeword, packjt77::pack77_strict,
    };
    use serde_json::json;

    fn message(text: &str) -> Message {
        Message {
            freq: 440.,
            dt: 0.1,
            snr: -21.,
            msg: text.into(),
            sync: 1.,
            itone: [0; 79],
        }
    }

    fn event(kind: &str, text: &str, f: f64) -> Value {
        let (sender, recipients, identity) = parties(text);
        let tones = pack77_strict(text).map(|bits| {
            let cw: [u8; 174] = encode174_91(&bits).try_into().unwrap();
            get_ft8_tones_from_codeword(&cw)
                .iter()
                .map(ToString::to_string)
                .collect::<String>()
        });
        json!({"kind":kind,"sender":sender,"recipients":recipients,"identity":identity,
            "text": text, "tones":tones, "freq":f, "dt":0.1, "score":2.0, "metrics":{}})
    }

    #[test]
    fn sender_is_not_a_target_mentioned_in_another_role() {
        assert!(dx_target_sender(&message("CQ DX EA8/DL1ABC"), "ea8/dl1abc"));
        assert!(!dx_target_sender(&message("CQ EA8/DL1ABC"), "DL1ABC"));
        assert!(!dx_target_sender(&message("K1ABC W1XYZ -09"), "K1ABC"));
        assert!(!dx_target_sender(&message("K1ABC <...> -09"), "K1ABC"));
        let fox = message("W1XYZ RR73; K1ABC <ZL7AA> -12");
        assert!(dx_target_sender(&fox, "ZL7AA"));
        assert!(!dx_target_sender(&fox, "W1XYZ"));
        assert!(!dx_target_sender(&fox, "K1ABC"));
    }

    #[test]
    fn upgrade_does_not_suppress_other_formal_words_or_publish_twice() {
        let r = json!({"target":"ZL7AA","my":"K1ABC"});
        let mut ledger = Ledger::default();
        let trace = ledger
            .offer(
                &r,
                json!({"kind":"trace","text":"do not show","freq":440.0,"dt":0.1}),
                Source::Experiment,
            )
            .unwrap();
        assert_eq!(trace.text, "");
        let weak = event("weak", "K1ABC ZL7AA -12", 441.);
        let first = ledger.offer(&r, weak.clone(), Source::Experiment).unwrap();
        assert_eq!(first.id, trace.id);
        let formal = event("formal", "K1ABC ZL7AA -10", 442.);
        let strong = ledger.offer(&r, formal.clone(), Source::Neural).unwrap();
        assert_eq!(strong.id, trace.id);
        assert_eq!(strong.provenance, Source::Neural);
        assert_eq!(strong.text, "K1ABC ZL7AA -10");
        assert!(ledger.offer(&r, weak, Source::Experiment).is_none());
        let mut mirror = formal;
        mirror["freq"] = json!(1650.);
        assert!(ledger.offer(&r, mirror, Source::Regular).is_none());
        let other = ledger
            .offer(
                &r,
                event("formal", "W1XYZ ZL7AA -10", 442.),
                Source::Regular,
            )
            .unwrap();
        assert_ne!(other.id, strong.id);
        let line = serde_json::to_string(&strong).unwrap();
        let restored: DxSignal = serde_json::from_str(&line).unwrap();
        assert_eq!(restored.itone, strong.itone);
    }

    #[test]
    fn keep_history_and_current_word_separate_and_anchor_positions() {
        let r = json!({"target":"ZL7AA"});
        let mut ledger = Ledger::default();
        let mut old = event("formal", "K1ABC ZL7AA -12", 400.);
        old["tones"] = json!("0".repeat(79));
        ledger.offer(&r, old.clone(), Source::A7Memory).unwrap();
        assert!(ledger.offer(&r, old, Source::A7Memory).is_none());
        let weak = event("weak", "K1ABC ZL7AA -12", 400.);
        let a = ledger.offer(&r, weak.clone(), Source::Experiment).unwrap();
        let mut b = weak;
        b["freq"] = json!(402.5);
        b["score"] = json!(3.);
        assert_eq!(a.id, ledger.offer(&r, b, Source::Experiment).unwrap().id);
        let c = ledger
            .offer(
                &r,
                event("weak", "K1ABC ZL7AA +04", 405.),
                Source::Experiment,
            )
            .unwrap();
        assert_ne!(a.id, c.id);
        assert_eq!(ledger.0.len(), 3);
    }
}
