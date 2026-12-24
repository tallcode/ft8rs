//! Ordered merge / hash spelling policy adapted from ft8rs 7271a73
//! neural::forward with the B13 observation id and time sidecar.
use super::*;
use std::collections::VecDeque;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Gate,
    Reference,
}

fn same_signal(a: &StreamDecodedMessage, b: &StreamDecodedMessage) -> bool {
    a.itone == b.itone && (a.freq - b.freq).abs() <= 5. && (a.dt - b.dt).abs() <= 0.3
}

// Prefer the established display spelling when the other receiver resolves a
// hash first. Pending rows never delay unrelated signals, including other
// messages from the same sender. Closing both channels flushes the queue.
pub(super) struct Packet(
    pub Source,
    pub StreamDecodedMessage,
    pub crate::lineage::Stamp,
);
#[cfg(test)]
impl From<(Source, StreamDecodedMessage)> for Packet {
    fn from((source, row): (Source, StreamDecodedMessage)) -> Self {
        Self(source, row, None)
    }
}
#[cfg(test)]
fn forward(
    rx: mpsc::Receiver<(Source, StreamDecodedMessage)>,
    cap: Instant,
    emit: impl FnMut(StreamDecodedMessage),
) {
    forward_recorded(rx, cap, None, emit);
}

pub(super) fn forward_recorded<T: Into<Packet>>(
    rx: mpsc::Receiver<T>,
    cap: Instant,
    #[cfg_attr(not(any(test, feature = "receiver-lab")), allow(unused_mut))] mut trace: Option<
        &mut crate::lineage::Trace,
    >,
    mut emit: impl FnMut(StreamDecodedMessage),
) {
    #[cfg(not(any(test, feature = "receiver-lab")))]
    let _ = (&trace,);
    let mut pending: VecDeque<(Instant, (StreamDecodedMessage, Option<usize>))> = VecDeque::new();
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
        let (row, id) = if let Some(value) = input {
            let Packet(src, row, stamp) = value.into();
            #[cfg(not(any(test, feature = "receiver-lab")))]
            let _ = (&stamp,);
            #[cfg(not(any(test, feature = "receiver-lab")))]
            let id = None;
            #[cfg(any(test, feature = "receiver-lab"))]
            let id = trace
                .as_deref_mut()
                .zip(stamp)
                .map(|(t, s)| t.produced(&row, s));
            if sent.iter().any(|x| same_signal(x, &row)) {
                continue;
            }
            if let Some(i) = pending.iter().position(|(_, (x, _))| same_signal(x, &row)) {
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
                pending.push_back(((now + Duration::from_millis(700)).min(cap), (row, id)));
                continue;
            }
            (row, id)
        } else {
            pending.pop_front().expect("waiting for a hash row").1
        };
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&id,);
        sent.push(row.clone());
        #[cfg(any(test, feature = "receiver-lab"))]
        if let (Some(t), Some(i)) = (trace.as_deref_mut(), id) {
            t.select(i);
        }
        emit(row);
    }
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
