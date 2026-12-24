//! Native peer exchange. Adapted from ft8rs 7271a73 decode/hybrid/mod.rs,
//! cooperative/ledger.rs and B10 partners/mod.rs. Consume *only* Plus and
//! ordinary JTDX messages. A direction seals at its own producer's end, never
//! at an arbitrary worker join. Neither AGC nor recovery receives this port.
use super::*;

pub(crate) enum Notice {
    Plus(Row, bool),
    Sealed,
    Peer(StreamDecodedMessage),
    Done(Vec<Row>),
}

pub(super) struct Exchange {
    pending_plus: bool,
    pending_jtdx: bool,
    raw: Option<Vec<StreamDecodedMessage>>,
    pub(super) plus: Vec<Row>,
    pub(super) ordinary: Vec<Row>,
    pub(super) plus_seen: Vec<StreamDecodedMessage>,
    pub(super) jtdx_seen: Vec<StreamDecodedMessage>,
}

impl Exchange {
    pub(super) fn new(active: bool, jtdx: bool, residual: bool) -> Self {
        Self {
            pending_plus: active,
            pending_jtdx: active && jtdx,
            raw: residual.then(Vec::new),
            plus: Vec::new(),
            ordinary: Vec::new(),
            plus_seen: Vec::new(),
            jtdx_seen: Vec::new(),
        }
    }
    pub(super) fn pending(&self) -> bool {
        self.pending_plus || self.pending_jtdx
    }

    pub(super) fn seen(&self) -> (&[StreamDecodedMessage], &[StreamDecodedMessage]) {
        (&self.plus_seen, &self.jtdx_seen)
    }
    pub(super) fn accept(&mut self, message: Notice) -> Option<SignalSource> {
        use StreamDecodeProvenance::*;
        match message {
            Notice::Plus(mut row, early) => {
                assert!(self.pending_plus);
                if matches!(row.provenance, CandidateRetry | PlusCompatibility) {
                    return None;
                }
                if row.provenance == Regular {
                    if let Some(raw) = self.raw.as_mut() {
                        raw.push(row.decode.clone());
                    }
                }
                if row.provenance == Regular || (!early && row.provenance == A8List) {
                    row.provenance = Unknown
                }
                self.plus_seen.push(row.decode.clone());
                self.plus.push(row);
            }
            Notice::Peer(row) => {
                assert!(self.pending_jtdx);
                self.jtdx_seen.push(row)
            }
            Notice::Sealed => {
                assert!(self.pending_plus);
                self.pending_plus = false;
                return Some(SignalSource::Wsjtx);
            }
            Notice::Done(rows) => {
                assert!(self.pending_jtdx);
                self.ordinary = rows;
                self.pending_jtdx = false;
                return Some(SignalSource::Jtdx);
            }
        }
        None
    }
    pub(super) fn recovery(
        &self,
        dir: SignalSource,
        cfg: &StreamDecodeConfig,
    ) -> (&'static str, Vec<StreamDecodedMessage>) {
        let (name, source, peer) = match dir {
            SignalSource::Wsjtx => ("to-jtdx", &self.plus, &self.jtdx_seen),
            SignalSource::Jtdx => ("to-plus", &self.ordinary, &self.plus_seen),
            SignalSource::Recovery => unreachable!("recovery cannot seed a peer"),
        };
        (name, cancellation_seeds(source, peer, dir, cfg))
    }
    pub(super) fn clean_seeds(&mut self) -> Vec<StreamDecodedMessage> {
        assert!(!self.pending());
        let mut raw = self.raw.take().expect("sealed residual consumer");
        for row in &self.ordinary {
            if row.provenance == StreamDecodeProvenance::Regular
                && !raw.iter().any(|s| same_signal(s, &row.decode))
            {
                raw.push(row.decode.clone());
            }
        }
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use StreamDecodeProvenance::*;
    fn tagged(f: f64, provenance: StreamDecodeProvenance) -> Row {
        Row {
            decode: StreamDecodedMessage {
                freq: f,
                dt: 0.,
                snr: -5.,
                msg: "CQ DL1ABC JO62".into(),
                sync: 1.,
                itone: [2; 79],
            },
            provenance,
        }
    }
    #[test]
    fn b11_peers_seal_independently_and_only_regular_seeds_survive() {
        let mut x = Exchange::new(true, true, true);
        x.accept(Notice::Plus(tagged(1000., Regular), true));
        x.accept(Notice::Plus(tagged(1100., CandidateRetry), false));
        x.accept(Notice::Plus(tagged(1200., A8List), false));
        assert_eq!(
            x.accept(Notice::Done(vec![
                tagged(1001., Regular),
                tagged(1300., Regular),
                tagged(1400., Unknown)
            ])),
            Some(SignalSource::Jtdx)
        );
        assert!(x.pending());
        assert_eq!(x.plus.len(), 2);
        assert_eq!(x.accept(Notice::Sealed), Some(SignalSource::Wsjtx));
        assert!(!x.pending());
        assert_eq!(
            x.clean_seeds().iter().map(|r| r.freq).collect::<Vec<_>>(),
            [1000., 1300.]
        );
        let mut y = Exchange::new(true, false, true);
        y.accept(Notice::Sealed);
        assert!(y.clean_seeds().is_empty());
        assert!(!Exchange::new(false, true, false).pending());
    }
}
