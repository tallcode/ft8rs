//! FT4 slot owner. The native prefix runs even when the recovery budget is zero.
//! All later work receives frozen observations and pre-slot private state only.
use crate::decode::{
    cooperative::observation::jtdx_branch_configs,
    experiment::ft4 as exp,
    ft4::{Hit, Wsjtx},
    jtdx4::Jtdx,
};
use crate::stream::session::{
    StreamDecodeProvenance as Source, StreamDecodedWithProvenance as Row,
};
use crate::StreamDecodeConfig;
use std::{collections::HashSet, time::Instant};

mod native;
mod recovery;
use super::callsign::Filter;
use exp::pool::{AudioView, Input};
use native::{Engine, Observation};

pub(crate) struct Receiver {
    wsjtx: Wsjtx,
    plain: Jtdx,
    agc: Jtdx,
    filter: Option<Filter>,
}

fn fork(state: &Jtdx) -> Jtdx {
    Jtdx {
        book: state.book.clone_book(),
        avexdt: state.avexdt,
    }
}

#[derive(Clone, Copy)]
struct Slot<'a> {
    cfg: &'a StreamDecodeConfig,
    pcm: &'a [f32],
    deadline: Option<Instant>,
}

impl Slot<'_> {
    fn expired(self) -> bool {
        self.deadline.is_some_and(|t| Instant::now() >= t)
    }
}

// Tracking is a property of the first native display copy only. A terminal
// callback has no way to present a codeword to the cancellation owner.
enum VerifiedHit<'a> {
    Native(&'a Hit, usize),
    Trial(&'a Hit, usize),
    Special(&'a Row, (u8, u8)),
}

impl VerifiedHit<'_> {
    fn row(&self) -> &Row {
        match self {
            Self::Native(h, _) | Self::Trial(h, _) => &h.row,
            Self::Special(row, _) => row,
        }
    }
    fn admitted(&self, filter: &mut Filter, cfg: &StreamDecodeConfig) -> bool {
        let row = self.row();
        let text = &row.decode.msg;
        match self {
            Self::Native(h, ap) | Self::Trial(h, ap) => {
                // A blank AP mask represents erasures, not supplied calls.
                // Never promote a JTDX or a retry observation to Regular.
                let source = match ap {
                    0 => row.provenance,
                    2.. if cfg.mycall.as_deref().unwrap_or("").trim().is_empty() => Source::Unknown,
                    _ => Source::from_wsjtx_pass(*ap),
                };
                let word = matches!(self, Self::Native(..)).then_some(&h.code);
                filter.accepts_ft4(text, source, exp::message_type(&h.code), word)
            }
            Self::Special(_, kind) => filter.accepts_ft4(text, row.provenance, *kind, None),
        }
    }
}

struct Delivery<'a, F> {
    filter: Option<&'a mut Filter>,
    rejected: HashSet<String>,
    seen: HashSet<String>,
    emit: F,
}

impl<F: FnMut(&Row) -> Result<(), String>> Delivery<'_, F> {
    fn offer(&mut self, slot: Slot<'_>, hit: VerifiedHit<'_>) -> Result<(), String> {
        let row = hit.row();
        if self
            .filter
            .as_deref_mut()
            .is_some_and(|f| !hit.admitted(f, slot.cfg))
        {
            // Preserve the original search exclusions without reserving a
            // display position. Another source can still deliver this text.
            self.rejected.insert(row.decode.msg.clone());
            return Ok(());
        }
        if !self.seen.insert(row.decode.msg.clone()) {
            return Ok(());
        }
        if let VerifiedHit::Native(h, _) = hit {
            let cfg = slot.cfg;
            if cfg.hybrid_experiment && !slot.expired() {
                if let Some(freq) =
                    exp::track(h, slot.pcm).filter(|hz| (cfg.nfa..=cfg.nfb).contains(hz))
                {
                    let mut copy = row.clone();
                    copy.decode.freq = freq;
                    copy.provenance = Source::Experiment;
                    return (self.emit)(&copy);
                }
            }
        }
        (self.emit)(row)
    }
}

impl Receiver {
    pub(crate) fn new(wsjtx: Wsjtx, plain: Jtdx, cfg: &StreamDecodeConfig) -> Self {
        Self {
            wsjtx,
            agc: fork(&plain),
            filter: Filter::configured(cfg),
            plain,
        }
    }

    pub(crate) fn run(
        &mut self,
        cfg: &StreamDecodeConfig,
        pcm: &[f32],
        deadline: Option<Instant>,
        emit: impl FnMut(&Row) -> Result<(), String>,
    ) -> Result<usize, String> {
        let begin = Instant::now();
        let slot = Slot { cfg, pcm, deadline };
        let mut delivery = Delivery {
            filter: self.filter.as_mut(),
            rejected: HashSet::new(),
            seen: HashSet::new(),
            emit,
        };
        let book = self.wsjtx.0.clone_book();
        let isolated = fork(&self.plain);
        let mut native = Vec::new();
        let mut occupied = Vec::new();
        let mut observe = |Observation { hit, ap }| {
            occupied.push(hit.row.decode.freq as f32);
            delivery.offer(slot, VerifiedHit::Native(&hit, ap))?;
            native.push(hit); // even a duplicate can carry a different codeword
            Ok(())
        };
        let mut engine = Engine::default();
        let view = AudioView {
            input: Input::Slot,
            pcm,
        };
        engine.drive(&mut self.wsjtx, cfg, view, &mut observe)?;
        let [plain, agc] = jtdx_branch_configs(cfg);
        // AGC starts with its own persistent history, never a plain JTDX
        // result. Only the caller updates Delivery, in W, J, AGC order.
        // Commit the speculative AGC state only after all callbacks succeed.
        if cfg.hybrid_experiment && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1)
        {
            let mut isolated_agc = fork(&self.agc);
            std::thread::scope(|scope| -> Result<(), String> {
                let (tx, rx) = std::sync::mpsc::channel();
                let cfg_agc = &agc;
                let speculative = std::thread::Builder::new().spawn_scoped(scope, move || {
                    let mut private = Engine::default();
                    private.drive(&mut isolated_agc, cfg_agc, view, move |hit| {
                        tx.send(hit)
                            .map_err(|_| String::from("AGC receiver closed"))
                    })?;
                    Ok::<_, String>((isolated_agc, private.pool))
                });
                engine.drive(&mut self.plain, &plain, view, &mut observe)?;
                if let Ok(handle) = speculative {
                    for hit in rx {
                        observe(hit)?;
                    }
                    let (lane, pool) = handle.join().map_err(|_| "AGC worker panicked")??;
                    self.agc = lane;
                    engine.pool.append_native(pool);
                } else {
                    engine.drive(&mut self.agc, &agc, view, &mut observe)?;
                }
                Ok(())
            })?;
        } else {
            engine.drive(&mut self.plain, &plain, view, &mut observe)?;
            engine.drive(&mut self.agc, &agc, view, observe)?;
        }
        let residual = recovery::run(&mut engine, slot, &book, isolated, &native, |hit| {
            occupied.push(hit.row().decode.freq as f32);
            delivery.offer(slot, hit)
        })?;
        if cfg.hybrid_experiment && !slot.expired() && pcm.len() >= 72576 && cfg.ndepth >= 3 {
            let mut known = delivery.seen.clone();
            known.extend(delivery.rejected.drain());
            engine.mix(slot, residual.as_deref(), begin, known, occupied, |row| {
                delivery.offer(slot, VerifiedHit::Special(row, (1, 0)))
            })?;
        }
        Ok(delivery.seen.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DecodeMode, DecodeProfile, StreamDecodedMessage};
    fn row(freq: f64, provenance: Source) -> Row {
        Row {
            decode: StreamDecodedMessage {
                msg: "CQ K1ABC FN42".into(),
                freq,
                snr: -15.,
                sync: 1.,
                dt: 0.2,
                itone: [0; 79],
            },
            provenance,
        }
    }

    #[test]
    fn first_arrival_does_not_mutate_seed_or_upgrade_unknown() {
        let cfg = StreamDecodeConfig {
            mode: DecodeMode::Ft4,
            profile: DecodeProfile::Hybrid,
            hybrid_experiment: true,
            ..Default::default()
        };
        let slot = Slot {
            cfg: &cfg,
            pcm: &[],
            deadline: Some(Instant::now()),
        };
        let native = Hit {
            row: row(900., Source::Unknown),
            code: [1; 174],
        };
        let later = row(910., Source::Experiment);
        let mut rows = vec![];
        let mut delivery = Delivery {
            filter: None,
            rejected: HashSet::new(),
            seen: HashSet::new(),
            emit: |r: &Row| {
                rows.push(r.clone());
                Ok(())
            },
        };
        delivery
            .offer(slot, VerifiedHit::Native(&native, 0))
            .unwrap();
        delivery
            .offer(slot, VerifiedHit::Special(&later, (1, 0)))
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].provenance, Source::Unknown);
        assert_eq!(rows[0].decode.freq, 900.);
        assert_eq!(native.code, [1; 174]);
    }

    #[test]
    fn rejected_ft4_copy_does_not_reserve_delivery_or_seed_memory() {
        let cfg = StreamDecodeConfig {
            mode: DecodeMode::Ft4,
            profile: DecodeProfile::Hybrid,
            hybrid_callsign_filter: true,
            ..Default::default()
        };
        let slot = Slot {
            cfg: &cfg,
            pcm: &[],
            deadline: None,
        };
        let mut trial = Hit {
            row: row(950., Source::CandidateRetry),
            code: exp::mix::word("CQ D1DX KN87").unwrap(),
        };
        trial.row.decode.msg = "CQ D1DX KN87".into();
        let mut filter = Filter::fixture();
        let mut sent = Vec::new();
        let mut out = Delivery {
            seen: HashSet::new(),
            rejected: HashSet::new(),
            filter: Some(&mut filter),
            emit: |r: &Row| {
                sent.push(r.provenance);
                Ok(())
            },
        };
        out.offer(slot, VerifiedHit::Trial(&trial, 0)).unwrap();
        assert!(out.seen.is_empty());
        assert_eq!(out.rejected.len(), 1);
        trial.row.provenance = Source::Regular;
        out.offer(slot, VerifiedHit::Native(&trial, 0)).unwrap();
        out.offer(slot, VerifiedHit::Native(&trial, 0)).unwrap();
        assert_eq!(out.seen.len(), 1);
        assert_eq!(sent, [Source::Regular]);
        assert!(filter.accepts_ft4(&trial.row.decode.msg, Source::Unknown, (1, 0), None));
    }
}
