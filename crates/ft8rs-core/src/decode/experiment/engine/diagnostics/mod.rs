//! One worker, one slot. Counters include cache hits. Diagnostic values never
//! feed search ordering or admission. Capture after the installed call returns.
use crate::data::Decoder;
use crate::plan::{Route, ROUTES};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
#[derive(Default)]
pub(super) struct Calls {
    count: [[Cell<u32>; Decoder::COUNT]; 8],
    words: [Cell<u32>; 8],
    digest: [Cell<u64>; 8],
    components: RefCell<Vec<Value>>,
}
impl Calls {
    pub(super) fn record(&self, path: Route, d: Decoder, vector: u64, word: Option<&[u8]>) {
        let i = path as usize;
        let n = &self.count[i][d as usize];
        n.set(n.get() + 1);
        self.words[i].set(self.words[i].get() + word.is_some() as u32);
        let mut hash = self.digest[i].get().rotate_left(13) ^ vector ^ (d as u64);
        if let Some(bits) = word {
            for b in bits {
                hash = hash.rotate_left(1) ^ u64::from(*b)
            }
        }
        self.digest[i].set(hash);
    }
    // Pre-admission decisions only. No implication of display or independent support.
    pub(super) fn component(
        &self,
        path: Route,
        d: Decoder,
        vector: u64,
        method: &str,
        word: &[u8; 174],
    ) {
        let tones = crate::decode::genft8::get_ft8_tones_from_codeword(word);
        self.components
            .borrow_mut()
            .push(json!({"route":path,"provider":d,"vector":vector,
            "method":method,"tones":crate::digits(&tones)}));
    }
    pub(super) fn snapshot(&self) -> Value {
        let mut v = json!({});
        for r in ROUTES {
            let i = r as usize;
            v[serde_json::to_value(r).unwrap().as_str().unwrap()] = json!({
                "plus":self.count[i][0].get(),"jtdx":self.count[i][1].get(),
                "ft8_ldpc":self.count[i][Decoder::Ft8Ldpc as usize].get(),
                "fms":self.count[i][Decoder::Fms as usize].get(),
                "pb_osd":self.count[i][Decoder::PbOsd as usize].get(),
                "wu2007":self.count[i][Decoder::Wu2007 as usize].get(),
                "words":self.words[i].get(),"digest":self.digest[i].get()});
        }
        if !self.components.borrow().is_empty() {
            v["external_candidates"] = json!(*self.components.borrow());
        }
        v
    }
}
