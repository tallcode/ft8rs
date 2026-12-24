//! Source: ft8rs 7271a73 neural/reference/fec.rs via B13 detail.
use super::{
    fec::{digits, value},
    Word,
};
use crate::decode::packjt77::{A1, A2, A3, A4, C38, MAX22, N_TOKENS};
// A presentation-only lookup, rebuilt for each independent recording. It has
// no references to a decoder session and cannot affect candidate decisions.
#[derive(Default)]
pub(super) struct Display(pub(super) std::collections::HashMap<(usize, usize), String>);
impl Display {
    fn remember(&mut self, call: String) {
        if call.len() < 3 || call.contains(' ') {
            return;
        }
        for width in [10, 12, 22] {
            let number = crate::decode::packjt77::ihashcall(&call, width);
            self.0.insert((width, number), call.clone());
        }
    }
    pub fn text(&mut self, w: &Word, original: &str) -> String {
        let mut keys = vec![];
        let mut msg = original.to_string();
        let mut add = |b: &[u8]| {
            let n = value(b);
            if n >= N_TOKENS + MAX22 {
                if let Some(c) = digits(n - N_TOKENS - MAX22, &[A1, A2, A3, A4, A4, A4]) {
                    self.remember(c)
                }
            } else if n >= N_TOKENS {
                keys.push((22, n - N_TOKENS))
            }
        };
        match value(&w[74..77]) {
            1 | 2 => {
                add(&w[..28]);
                add(&w[29..57]);
            }
            3 => {
                add(&w[1..29]);
                add(&w[29..57]);
            }
            4 => {
                if let Some(c) = digits(value(&w[12..70]), &[&C38[..]; 11]) {
                    self.remember(c)
                }
                if w[73] == 0 {
                    keys.push((12, value(&w[..12])))
                }
            }
            0 if value(&w[71..74]) == 1 => {
                add(&w[..28]);
                add(&w[28..56]);
                keys.push((10, value(&w[56..66])))
            }
            5 => {
                keys.push((12, value(&w[..12])));
                keys.push((22, value(&w[12..34])))
            }
            _ => {}
        }
        if msg.contains("<...>") {
            let mut it = keys.into_iter();
            msg = msg
                .split("<...>")
                .enumerate()
                .map(|(i, s)| {
                    if i == 0 {
                        s.to_string()
                    } else {
                        format!(
                            "<{}>{}",
                            it.next()
                                .and_then(|k| self.0.get(&k))
                                .map(String::as_str)
                                .unwrap_or("..."),
                            s
                        )
                    }
                })
                .collect();
        }
        msg
    }
}
