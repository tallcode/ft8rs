//! Supplemental FT8 reception for Hybrid. Two searches can borrow the same
//! input and share verified RTen weights. Their residuals, hypotheses, hash
//! resolution and cross-slot histories always stay separate.
mod channel;
mod gate;
mod hypotheses;
mod model;
mod reference;
mod shared;

use crate::stream::{
    session::{StreamDecodeConfig, StreamDecodedMessage},
    SlotTimestamp,
};
pub(crate) use gate::read_model;
use rten_tensor::{prelude::*, Tensor, TensorView};
use std::{
    borrow::Cow,
    collections::VecDeque,
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

// Sound cards deliver whole blocks. A valid N50 window can end on either
// side of 15 s. Never pad or truncate the audio used by native receivers.
fn full_slot(samples: &[f32]) -> Option<Cow<'_, [f32]>> {
    const SLOT: usize = 15 * 12_000;
    if samples.len() < 172_800 {
        return None;
    }
    if samples.len() >= SLOT {
        return Some(Cow::Borrowed(&samples[..SLOT]));
    }
    let mut padded = vec![0.; SLOT];
    padded[..samples.len()].copy_from_slice(samples);
    Some(Cow::Owned(padded))
}

pub(crate) struct Receiver {
    gate: gate::Receiver,
    aligned: Option<reference::Receiver>,
}

impl Receiver {
    pub(crate) fn load(path: &Path) -> Result<Self, String> {
        let gate = gate::Receiver::load(path)?;
        let aligned = reference::Receiver::from_gate(&gate);
        Ok(Self { gate, aligned })
    }

    pub(crate) fn has_screener(&self) -> bool {
        self.gate.has_screener()
    }

    pub(crate) fn receive(
        &mut self,
        samples: &[f32],
        config: &StreamDecodeConfig,
        time: &SlotTimestamp,
        deadline: Instant,
        emit: impl FnMut(StreamDecodedMessage),
    ) -> Result<(), String> {
        crate::stream::validation::validate_frequency_range(config.nfa, config.nfb)?;
        // The full-slot search requires both v5 graphs. Preserve the original
        // single-receiver behavior for a missing screener or partial slot.
        if self.aligned.is_none() {
            if let Some(path) = config.hybrid_nn_model.as_deref() {
                // An in-place repair need not restart the receiving session.
                self.gate.reload_screener(path);
                self.aligned = reference::Receiver::from_gate(&self.gate);
            }
        }
        let Some((aligned, input)) = self
            .aligned
            .as_mut()
            .and_then(|r| full_slot(samples).map(|s| (r, s)))
        else {
            return self.gate.receive(samples, config, time, deadline, emit);
        };
        let samples = input.as_ref();
        if !samples.iter().all(|v| v.is_finite()) {
            return Ok(());
        }
        let gate = &mut self.gate;
        let cap = (Instant::now() + Duration::from_millis(4250)).min(deadline);
        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            let first = tx.clone();
            let main = scope.spawn(move || {
                gate.receive(samples, config, time, deadline, |row| {
                    let _ = first.send((Source::Gate, row));
                })
            });
            let other = scope.spawn(move || {
                aligned.receive(samples, config, time, deadline, |row| {
                    // Fine alignment can move the peak past the configured edge.
                    if (config.nfa..=config.nfb).contains(&row.freq) && row.dt.is_finite() {
                        let _ = tx.send((Source::Reference, row));
                    }
                })
            });
            forward(rx, cap, emit);
            let main = main.join();
            let other = other.join();
            main.map_err(|_| "NN weak-signal worker failed".to_string())??;
            other.map_err(|_| "NN full-slot worker failed".to_string())?
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Gate,
    Reference,
}

fn same_signal(a: &StreamDecodedMessage, b: &StreamDecodedMessage) -> bool {
    a.itone == b.itone && (a.freq - b.freq).abs() <= 5. && (a.dt - b.dt).abs() <= 0.3
}

// Prefer the established display spelling when the other receiver resolves a
// hash first. Pending rows never delay unrelated signals, including other
// messages from the same sender. Closing both channels flushes the queue.
fn forward(
    rx: mpsc::Receiver<(Source, StreamDecodedMessage)>,
    cap: Instant,
    mut emit: impl FnMut(StreamDecodedMessage),
) {
    let mut pending: VecDeque<(Instant, StreamDecodedMessage)> = VecDeque::new();
    let mut sent: Vec<StreamDecodedMessage> = Vec::new();
    loop {
        let input = if let Some((due, _)) = pending.front() {
            let wait = due.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                None
            } else {
                rx.recv_timeout(wait).ok()
            }
        } else {
            match rx.recv() {
                Ok(value) => Some(value),
                Err(_) => break,
            }
        };
        let row = if let Some((src, row)) = input {
            if sent.iter().any(|x| same_signal(x, &row)) {
                continue;
            }
            if let Some(i) = pending.iter().position(|(_, x)| same_signal(x, &row)) {
                if src == Source::Reference {
                    continue;
                }
                pending.remove(i);
            }
            let now = Instant::now();
            if src == Source::Reference
                && row.msg.contains('<')
                && !row.msg.contains("<...>")
                && now < cap
            {
                pending.push_back(((now + Duration::from_millis(700)).min(cap), row));
                continue;
            }
            row
        } else {
            pending.pop_front().expect("waiting for a hash row").1
        };
        sent.push(row.clone());
        emit(row);
    }
}

fn infer(
    model: &rten::Model,
    opts: &rten::RunOptions,
    x: &[f32],
    size: usize,
) -> Result<Vec<f32>, String> {
    let n = x.len() / (79 * 48);
    let input = TensorView::from_data(&[n, 79, 48], x);
    let output: Tensor<f32> = model
        .run_one(input.into(), Some(opts.clone()))
        .map_err(|e| e.to_string())?
        .try_into()
        .map_err(|e| format!("{e}"))?;
    if output.len() != n * size {
        return Err("Unexpected v5 output size".into());
    }
    let v = output.to_vec();
    if !v.iter().all(|x| x.is_finite()) {
        return Err("Non-finite v5 outputs".into());
    }
    Ok(v)
}

fn ghost(a: &StreamDecodedMessage, b: &StreamDecodedMessage) -> bool {
    if (a.freq - b.freq).abs() >= 50. {
        return false;
    }
    let offset = (a.freq - b.freq) / 6.25;
    let delay = (a.dt - b.dt) / 0.16;
    for freq in offset.floor() as i32..=offset.ceil() as i32 {
        for lag in delay.floor() as i32 - 1..=delay.ceil() as i32 + 1 {
            let (mut n, mut same) = (0, 0);
            for i in (7..36).chain(43..72) {
                if let Some(&v) = b.itone.get((i + lag) as usize) {
                    if (0..8).contains(&(v - freq)) {
                        n += 1;
                        if a.itone[i as usize] == v - freq {
                            same += 1
                        }
                    }
                }
            }
            if n >= 20 && same * 5 >= n * 2 {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(freq: f64, msg: &str) -> StreamDecodedMessage {
        StreamDecodedMessage {
            freq,
            dt: 0.,
            snr: -15.,
            sync: 1.,
            msg: msg.to_owned(),
            itone: [0; 79],
        }
    }

    #[test]
    fn full_receiver_accepts_sound_card_block_boundaries() {
        let data = vec![1.; 180_224];
        assert!(full_slot(&data[..172_799]).is_none());
        for len in [172_800, 179_968, 180_000, 180_224] {
            let window = full_slot(&data[..len]).unwrap();
            assert_eq!(window.len(), 180_000);
            assert_eq!(matches!(window, Cow::Borrowed(_)), len >= 180_000);
            let n = len.min(180_000);
            assert_eq!(&window[..n], &data[..n]);
            assert!(window[n..].iter().all(|&v| v == 0.));
        }
    }

    #[test]
    fn hash_wait_does_not_block_other_rows_or_change_a_published_row() {
        let (tx, rx) = mpsc::channel();
        let resolved = row(1000., "<K1ABC> W9XYZ 73");
        let unresolved = row(1000., "<...> W9XYZ 73");
        tx.send((Source::Reference, resolved.clone())).unwrap();
        tx.send((Source::Gate, row(1180., "CQ G1ABC IO91")))
            .unwrap();
        tx.send((Source::Gate, unresolved.clone())).unwrap();
        tx.send((Source::Reference, resolved)).unwrap();
        tx.send((Source::Reference, row(1420., "<K1ABC> N1ABC RR73")))
            .unwrap();
        drop(tx);
        let mut messages = Vec::new();
        forward(rx, Instant::now() + Duration::from_secs(2), |r| {
            messages.push(r.msg)
        });
        assert_eq!(
            messages,
            [
                "CQ G1ABC IO91",
                unresolved.msg.as_str(),
                "<K1ABC> N1ABC RR73"
            ]
        );
    }
}
