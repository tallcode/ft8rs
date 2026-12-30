//! Slot-local, receive-only hypotheses. Input rows must be trusted native rows.
//! Never commit a template result or partner hint to a native decoder.

use crate::decode::cooperative::{is_grid4, message::is_call, normalize_word};
use crate::decode::packjt77::{is_stdcall_suffix, pack77_strict};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;

const MAX_CONTACTS: usize = 24;
const MAX_DIRECT: usize = 6;
const MAX_PENDING: usize = 4;
const MAX_NEW: usize = 8;
const MAX_CACHE: usize = 4096;
type Bits = [u8; 77];

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Stage {
    // Earlier variants win a tie between copies in the same slot.
    Finished,
    AwaitEnd,
    PendingRr73,
    SentReport,
    CallerReport,
    Caller,
}

impl Stage {
    fn priority(self) -> u8 {
        match self {
            Self::PendingRr73 => 0,
            Self::CallerReport => 1,
            Self::SentReport => 2,
            Self::Caller => 3,
            Self::AwaitEnd => 4,
            Self::Finished => 5,
        }
    }

    fn lifetime(self) -> u8 {
        match self {
            Self::Finished => 2,
            Self::AwaitEnd | Self::PendingRr73 | Self::SentReport => 4,
            Self::Caller | Self::CallerReport => 8,
        }
    }
}

#[derive(Default)]
pub(super) struct Partners {
    target: String,
    operator: String,
    contacts: BTreeMap<String, (Stage, u8)>,
    // Memoize pure protocol conversion only. This map is never enumerated as
    // evidence, so an expired or stale partner cannot reappear from a hit.
    cache: Mutex<HashMap<String, Option<Bits>>>,
}

impl Clone for Partners {
    fn clone(&self) -> Self {
        Self {
            target: self.target.clone(),
            operator: self.operator.clone(),
            contacts: self.contacts.clone(),
            // Rebuild pure conversion caches lazily in the new session.
            cache: Mutex::default(),
        }
    }
}

fn plain(call: &str) -> bool {
    let base = call
        .strip_suffix("/P")
        .or_else(|| call.strip_suffix("/R"))
        .unwrap_or(call);
    base.len() <= 6 && !base.contains('/') && is_stdcall_suffix(call)
}

fn report(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 3 && matches!(b[0], b'+' | b'-') && b[1..].iter().all(u8::is_ascii_digit)
}

fn status(from_target: bool, tail: &[String]) -> Option<Stage> {
    let roger = if from_target {
        Stage::AwaitEnd
    } else {
        Stage::PendingRr73
    };
    let field = match tail {
        [] => "",
        [one] => one.as_str(),
        [r, loc] if r == "R" && is_grid4(loc) => return Some(roger),
        _ => return None,
    };
    match field {
        "73" => Some(Stage::Finished),
        "RR73" | "RRR" if from_target => Some(Stage::Finished),
        "RR73" | "RRR" => Some(Stage::AwaitEnd),
        "" => Some(Stage::Caller),
        loc if is_grid4(loc) => Some(Stage::Caller),
        r if r.strip_prefix('R').is_some_and(report) => Some(roger),
        r if report(r) => Some(if from_target {
            Stage::SentReport
        } else {
            Stage::CallerReport
        }),
        _ => None,
    }
}

impl Partners {
    pub fn advance(&mut self, target: &str, my: &str, rows: &[(String, f64, f64)]) {
        let target = normalize_word(target.trim());
        let my = normalize_word(my.trim());
        if self.target != target {
            if !self.target.is_empty() {
                *self = Self::default();
            }
            self.target = target.clone();
        }
        if self.operator != my {
            self.contacts.remove(&self.operator);
            self.operator = my;
        }
        self.contacts.retain(|_, (stage, age)| {
            *age += 1;
            *age < stage.lifetime()
        });
        if !is_call(&target) {
            return;
        }
        let mut add = |call: &str, state: Stage| {
            if call != target && is_call(call) {
                let entry = self.contacts.entry(call.to_owned()).or_insert((state, 0));
                if entry.1 > 0 || state < entry.0 {
                    *entry = (state, 0);
                }
            }
        };
        for (text, freq, dt) in rows {
            if !freq.is_finite() || *freq <= 0.0 || !dt.is_finite() || dt.abs() > 3.5 {
                continue;
            }
            let words: Vec<_> = text.split_whitespace().map(normalize_word).collect();
            match words.as_slice() {
                [a, rr, b, sender, r]
                    if rr == "RR73"
                        && sender == &target
                        && a != b
                        && is_call(a)
                        && is_call(b)
                        && report(r) =>
                {
                    add(a, Stage::Finished);
                    add(b, Stage::SentReport);
                }
                [a, b, tail @ ..] if is_call(a) && is_call(b) && (a == &target || b == &target) => {
                    let from_target = b == &target;
                    if let Some(state) = status(from_target, tail) {
                        add(if from_target { a } else { b }, state);
                    }
                }
                _ => {}
            }
        }
        if self.contacts.len() > MAX_CONTACTS {
            let chosen: HashSet<_> = self
                .ranked(&target, &self.operator)
                .into_iter()
                .take(MAX_CONTACTS)
                .map(|(call, _)| call)
                .collect();
            self.contacts.retain(|call, _| chosen.contains(call));
        }
    }

    fn ranked(&self, target: &str, my: &str) -> Vec<(String, Stage)> {
        let mut pool = Vec::new();
        if self.target == target {
            for (call, &(stage, age)) in &self.contacts {
                if call != &self.operator || self.operator == my {
                    pool.push((call.clone(), stage, age));
                }
            }
        }
        if is_call(my) && my != target && !pool.iter().any(|(call, ..)| call == my) {
            pool.push((my.to_owned(), Stage::Caller, 0));
        }
        pool.sort_by(|(a, x, t), (b, y, u)| {
            (a != my, x.priority(), t, a).cmp(&(b != my, y.priority(), u, b))
        });
        pool.into_iter()
            .map(|(call, stage, _)| (call, stage))
            .collect()
    }

    pub fn bank(&self, target: &str, my: &str, grid: &str, fox: bool) -> Vec<(String, [u8; 77])> {
        let x = normalize_word(target.trim());
        if !is_call(&x) {
            return Vec::new();
        }
        let my = normalize_word(my.trim());
        let grid = grid.trim().to_ascii_uppercase();
        let grid = grid.get(..4).filter(|g| is_grid4(g));
        let peers = self.ranked(&x, &my);
        let mut result = Vec::new();
        let mut unique = HashSet::new();
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut offer = |text: String| {
            if text.len() > 37 {
                return;
            }
            if cache.len() >= MAX_CACHE {
                cache.clear();
            }
            let bits = *cache.entry(text.clone()).or_insert_with(|| packed(&text));
            if let Some(payload) = bits {
                if unique.insert(payload) {
                    result.push((text, payload));
                }
            }
        };

        // Keep the short, stage-relevant hypotheses near the front of the
        // bank. The caller evaluates them against the received soft values.
        let direct = |peer: &str, tail: &str| -> String {
            let closing = matches!(tail, "" | "RR73" | "RRR" | "73");
            let both_plain = plain(peer) && plain(&x);
            let pair = if both_plain {
                format!("{peer} {x}")
            } else if (closing && !plain(&x)) || (!closing && plain(&x)) {
                format!("<{peer}> {x}")
            } else {
                format!("{peer} <{x}>")
            };
            if tail.is_empty() {
                pair
            } else {
                format!("{pair} {tail}")
            }
        };
        for (peer, stage) in peers.iter().take(MAX_DIRECT) {
            let tails = match stage {
                Stage::AwaitEnd | Stage::Finished => ["73", "RR73", "RRR", ""],
                Stage::Caller => ["", "RR73", "RRR", "73"],
                _ => ["RR73", "RRR", "73", ""],
            };
            for tail in tails {
                offer(direct(peer, tail));
            }
            if let Some(g) = grid {
                offer(direct(peer, g));
                offer(direct(peer, &format!("R {g}")));
            }
        }
        for prefix in ["CQ", "CQ DX"] {
            if let Some(g) = grid {
                offer(format!("{prefix} {x} {g}"));
            }
            offer(format!("{prefix} {x}"));
        }

        if fox {
            let pending: Vec<_> = peers
                .iter()
                .filter(|(p, state)| {
                    plain(p)
                        && (p == &my || matches!(state, Stage::PendingRr73 | Stage::SentReport))
                })
                .take(MAX_PENDING)
                .collect();
            let callers: Vec<_> = peers
                .iter()
                .filter(|(p, state)| {
                    plain(p) && (p == &my || matches!(state, Stage::Caller | Stage::CallerReport))
                })
                .take(MAX_NEW)
                .collect();
            for (first, _) in pending {
                for (second, _) in &callers {
                    if first != second {
                        for r in (-30..=32).step_by(2) {
                            offer(format!("{first} RR73; {second} <{x}> {r:+03}"));
                        }
                    }
                }
            }
        }

        for (peer, stage) in peers.iter().take(MAX_DIRECT) {
            let prefixes = if *stage == Stage::CallerReport {
                ["R", ""]
            } else {
                ["", "R"]
            };
            for prefix in prefixes {
                for r in -50..=50 {
                    offer(direct(peer, &format!("{prefix}{r:+03}")));
                }
            }
        }
        result
    }
}

fn packed(text: &str) -> Option<Bits> {
    let bits: Bits = pack77_strict(text)?.try_into().ok()?;
    // pack77_strict can still encode short arbitrary strings as free text.
    let fox = bits[71..] == [0, 0, 1, 0, 0, 0];
    let ordinary = matches!(&bits[74..], [0, 0, 1] | [0, 1, 0] | [1, 0, 0]);
    (if text.contains(" RR73; ") {
        fox
    } else {
        ordinary
    })
    .then_some(bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(message: &str) -> (String, f64, f64) {
        (message.into(), 1520.25, 0.133)
    }

    #[test]
    fn dx_templates_only_suggest_messages_sent_by_target() {
        let partners = Partners::default();
        let bank = partners.bank("ZL7AA", "K1ABC", "AE16aa", true);
        for expected in [
            "CQ DX ZL7AA AE16",
            "K1ABC ZL7AA AE16",
            "K1ABC ZL7AA R-07",
            "K1ABC ZL7AA +00",
            "K1ABC ZL7AA RR73",
        ] {
            assert!(bank
                .iter()
                .any(|(text, bits)| text == expected && packed(text) == Some(*bits)));
        }
        assert!(bank.iter().all(|(text, _)| !text.starts_with("ZL7AA ")));
        let portable = partners.bank("R5AF/O", "K1ABC", "", false);
        assert!(portable
            .iter()
            .any(|(text, _)| text == "<K1ABC> R5AF/O RR73"));
        assert!(portable
            .iter()
            .any(|(text, _)| text == "K1ABC <R5AF/O> -08"));
        assert!(packed("HELLO WORLD").is_none());
    }

    #[test]
    fn dx_templates_fox_pair_has_only_the_32_wire_reports() {
        let mut p = Partners::default();
        p.advance(
            "ZL7AA",
            "",
            &[row("ZL7AA K1ABC R-11"), row("ZL7AA JA1XYZ PM95")],
        );
        let bank = p.bank("ZL7AA", "", "", true);
        let fox: Vec<_> = bank
            .iter()
            .filter(|(text, _)| text.contains(" RR73; "))
            .collect();
        assert_eq!(fox.len(), 32);
        assert_eq!(fox[0].0, "K1ABC RR73; JA1XYZ <ZL7AA> -30");
        assert_eq!(fox[31].0, "K1ABC RR73; JA1XYZ <ZL7AA> +32");
        assert!(p
            .bank("ZL7AA", "", "", false)
            .iter()
            .all(|(text, _)| !text.contains(';')));
        p.advance("ZL7AA", "", &[row("K1ABC RR73; JA1XYZ <ZL7AA> -10")]);
        assert_eq!(p.contacts["K1ABC"].0, Stage::Finished);
        assert_eq!(p.contacts["JA1XYZ"].0, Stage::SentReport);
    }

    #[test]
    fn dx_templates_expire_and_never_carry_a_different_target_or_operator() {
        let mut p = Partners::default();
        p.advance(
            "ZL7AA",
            "W8FX",
            &[
                row("ZL7AA K1ABC R-11"),
                row("ZL7AA W8FX PM01"),
                row("CQ DX ZL7AA AE16"),
                row("ZL7AA <...> -03"),
            ],
        );
        assert_eq!(p.contacts.len(), 2);
        assert_eq!(p.ranked("ZL7AA", "W8FX")[0].0, "W8FX");
        assert_eq!(p.ranked("ZL7AA", "").len(), 1);
        assert!(p.ranked("VK9BB", "").is_empty());
        for _ in 0..4 {
            p.advance("ZL7AA", "", &[]);
        }
        assert!(p.ranked("ZL7AA", "").is_empty());
    }
}
