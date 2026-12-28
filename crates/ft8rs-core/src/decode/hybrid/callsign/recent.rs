//! Session-local calls observed in unassisted payloads. Reads never
//! extend a call's lifetime. No entries are exported to receiver memories.
use super::{targets, valid_tones, Source};
use crate::decode::{genft8::get_ft8_tones_from_77bits, packjt77::unpack77};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

const CAPACITY: usize = 1000;

#[derive(Default)]
pub(super) struct Recent {
    last: HashMap<Arc<str>, u64>,
    order: BTreeMap<u64, Arc<str>>,
    sequence: u64,
}

impl Recent {
    pub(super) fn contains(&self, call: &str) -> bool {
        self.last.contains_key(call)
    }

    fn remember(&mut self, call: &str) {
        self.sequence += 1;
        let key = if let Some(previous) = self.last.get_mut(call) {
            let key = self.order.remove(previous).expect("entry has a timestamp");
            *previous = self.sequence;
            key
        } else {
            if self.last.len() == CAPACITY {
                let (_, oldest) = self.order.pop_first().expect("full call history");
                self.last.remove(&oldest);
            }
            let key = Arc::<str>::from(call);
            self.last.insert(key.clone(), self.sequence);
            key
        };
        self.order.insert(self.sequence, key);
    }

    // Compare the same positions without a hash book. The rendered message
    // can contain a resolved hash even when angle brackets are absent.
    pub(super) fn observe(&mut self, calls: [Option<&str>; 2], tones: &[i32; 79]) {
        if calls == [None, None] {
            return;
        }
        let Some(text) = direct_text(tones) else {
            return;
        };
        let direct = targets(&text, tones, Source::Regular);
        self.observe_direct(calls, direct);
    }

    pub(super) fn observe_ft4(&mut self, calls: [Option<&str>; 2], word: &[u8; 174]) {
        use crate::decode::{encode174_91::encode174_91, experiment::ft4};
        // Check the complete received code before learning. As in FT8,
        // recover fields with an empty hash book, never from display text.
        if encode174_91(&word[..77]).as_slice() != word {
            return;
        }
        let bits: [u8; 77] = std::array::from_fn(|i| word[i] ^ (ft4::WHITE[i] - b'0'));
        let Some(text) = unpack77(&bits, None) else {
            return;
        };
        let direct = super::fields(&text, Some(ft4::message_type(word)), Source::Regular);
        self.observe_direct(calls, direct);
    }

    fn observe_direct(&mut self, calls: [Option<&str>; 2], direct: [Option<&str>; 2]) {
        for (call, decoded) in calls.into_iter().zip(direct) {
            if let Some(token) = call {
                if decoded == Some(token) {
                    self.remember(token);
                }
            }
        }
    }
}

// Inverse mapping of lib_wsjtx/ft8/genft8.rs. All 77 systematic bits
// precede the middle Costas array. Verify the complete word before learning.
fn direct_text(tones: &[i32; 79]) -> Option<String> {
    if !valid_tones(tones) {
        return None;
    }
    let bits: [u8; 77] = std::array::from_fn(|i| {
        let triplet = super::INVERSE_GRAY[tones[7 + i / 3] as usize];
        (triplet >> (2 - i % 3)) & 1
    });
    if get_ft8_tones_from_77bits(&bits) != *tones {
        return None;
    }
    unpack77(&bits, None)
}

#[test]
fn only_ordinary_observations_refresh_the_oldest_call() {
    let mut memory = Recent::default();
    for i in 0..CAPACITY {
        memory.remember(&format!("K{i}A"));
    }
    memory.remember("K0A");
    assert!(memory.contains("K1A"));
    memory.remember("B0A");
    assert!(memory.contains("K0A"));
    assert!(!memory.contains("K1A"));
    assert!(!memory.contains("B0A/P"));
    assert_eq!(memory.last.len(), CAPACITY);
    assert_eq!(memory.order.len(), CAPACITY);
}
