//! Private handoff between Hybrid and exp. Session state never enters DSP.
use super::*;
use crate::decode::cooperative::ParsedMessage;
use crate::decode::experiment::{
    field::{Cache, Job, Stage},
    FieldDiagnostics, PolarApContext,
};

#[derive(Default)]
pub(super) struct History(Vec<(SlotTimestamp, Vec<(String, f64)>)>);
impl History {
    pub(super) fn earlier(&self, now: &SlotTimestamp) -> &[(String, f64)] {
        self.0
            .iter()
            .find(|(t, _)| t.add_seconds(30) == *now)
            .map_or(&[], |(_, rows)| rows)
    }
    pub(super) fn observe(
        &mut self,
        now: &SlotTimestamp,
        w: &[StreamDecodedWithProvenance],
        j: &[StreamDecodedWithProvenance],
    ) {
        // Keep no stale entries across a gap, restart or backward seek.
        self.0.retain(|(t, _)| t.add_seconds(15) == *now);
        let regular = StreamDecodeProvenance::Regular;
        let mut prior = Vec::new();
        for a in w {
            if !matches!(
                a.provenance,
                StreamDecodeProvenance::Regular | StreamDecodeProvenance::Unknown
            ) {
                continue;
            }
            let r = &a.decode;
            if !crate::decode::experiment::valid_tones(&r.itone) || r.msg.contains('<') {
                continue;
            }
            let matched = j.iter().any(|b| {
                matches!(
                    b.provenance,
                    StreamDecodeProvenance::Regular | StreamDecodeProvenance::Unknown
                ) && (a.provenance == regular || b.provenance == regular)
                    && r.itone == b.decode.itone
                    && (r.freq - b.decode.freq).abs() < 5.
                    && (r.dt - b.decode.dt).abs() < 0.3
                    && b.decode.msg == r.msg
            });
            if matched {
                // A free text message can look exactly like a call. Check
                // the standard type and all transmitted tones before reuse.
                let Some(bits) = crate::decode::packjt77::pack77_strict(&r.msg) else {
                    continue;
                };
                if bits.len() != 77
                    || bits[74..] != [0, 0, 1]
                    || crate::decode::genft8::get_ft8_tones_from_77bits(&bits) != r.itone
                {
                    continue;
                }
                if let Some(sender) = ParsedMessage::parse(&r.msg)
                    .sender
                    .filter(|s| crate::decode::packjt77::is_stdcall(s))
                {
                    prior.push((sender, r.freq));
                }
            }
        }
        self.0.push((now.clone(), prior));
    }
}

pub(super) struct Worker<'a> {
    rows: mpsc::Receiver<StreamDecodedMessage>,
    done: thread::ScopedJoinHandle<'a, Result<FieldDiagnostics, String>>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn launch<'s, 'env>(
    scope: &'s thread::Scope<'s, 'env>,
    stage: Stage,
    wake: Option<mpsc::Sender<WorkerEvent>>,
    samples: &[f32],
    config: &'s StreamDecodeConfig,
    history: &'s [(String, f64)],
    deadline: Instant,
    cache: &'s Cache,
) -> Worker<'s> {
    let samples = samples[..samples.len().min(180000)].to_vec();
    let (tx, rows) = mpsc::channel();
    let done = scope.spawn(move || {
        guard_worker(|| {
            let job = Job {
                stage,
                samples: &samples,
                low: config.nfa,
                high: config.nfb,
                deadline,
                history: if config.lapcqonly { &[] } else { history },
                cache,
                allow_reports: config.lft8apon && !config.lapcqonly && config.ncontest < 6,
                context: PolarApContext {
                    enabled: config.lft8apon,
                    mycall: if config.lapcqonly {
                        None
                    } else {
                        config.mycall.as_deref()
                    },
                    hiscall: if config.lapcqonly {
                        None
                    } else {
                        config.hiscall.as_deref()
                    },
                    tails: false,
                    frequency: config.nfqso,
                    width: config.napwid,
                },
            };
            Ok(job.run(&mut |r| {
                let _ = tx.send(r.clone());
                if let Some(tx) = &wake {
                    let _ = tx.send(WorkerEvent::FieldReady);
                }
            }))
        })
    });
    Worker { rows, done }
}

impl Worker<'_> {
    pub(super) fn available(&self) -> impl Iterator<Item = StreamDecodedMessage> + '_ {
        self.rows.try_iter()
    }
    pub(super) fn finish(
        self,
        mut emit: impl FnMut(StreamDecodedMessage),
    ) -> Result<FieldDiagnostics, String> {
        for r in self.rows {
            emit(r);
        }
        self.done
            .join()
            .map_err(|_| "field worker aborted".to_owned())?
    }
}

pub(super) fn duplicate(old: &StreamDecodedMessage, row: &StreamDecodedMessage) -> bool {
    same_signal(old, row)
        || (old.itone == row.itone
            && (old.dt - row.dt).abs() < 0.3
            && (old.freq - row.freq).abs() < 5.)
}

pub(super) fn publish_row<F>(
    ledger: &mut OutputLedger,
    rows: &mut Vec<StreamDecodedMessage>,
    row: StreamDecodedMessage,
    clock: Instant,
    first: &mut Option<Duration>,
    error: &mut Option<String>,
    emit: &mut F,
) where
    F: FnMut(&StreamDecodedWithProvenance) -> Result<(), String>,
{
    if error.is_some()
        || ledger
            .tagged()
            .iter()
            .any(|old| duplicate(&old.decode, &row))
    {
        return;
    }
    first.get_or_insert(clock.elapsed());
    publish(
        ledger,
        SignalSource::Recovery,
        &row,
        StreamDecodeProvenance::Experiment,
        error,
        emit,
    );
    rows.push(row);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(provenance: StreamDecodeProvenance) -> StreamDecodedWithProvenance {
        let msg = "K1ABC W9XYZ R-12";
        let bits = crate::decode::packjt77::pack77_strict(msg).unwrap();
        StreamDecodedWithProvenance {
            provenance,
            decode: StreamDecodedMessage {
                msg: msg.into(),
                freq: 1125.,
                dt: 0.26,
                snr: -13.,
                sync: 3.,
                itone: crate::decode::genft8::get_ft8_tones_from_77bits(&bits),
            },
        }
    }

    #[test]
    fn only_matching_native_standard_messages_from_the_previous_transmit_period() {
        use StreamDecodeProvenance::*;
        let mut h = History::default();
        let t = SlotTimestamp::parse("231231_235945").unwrap();
        let read = |h: &History| h.earlier(&t.add_seconds(30)).to_vec();
        h.observe(&t, &[candidate(Unknown)], &[candidate(Regular)]);
        assert_eq!(read(&h), vec![("W9XYZ".to_string(), 1125.)]);
        for offset in [-30, 0, 15, 45, 60] {
            assert!(h.earlier(&t.add_seconds(offset)).is_empty());
        }
        for (a, b) in [
            (Experiment, Regular),
            (Regular, Experiment),
            (Unknown, Unknown),
            (A7Memory, Regular),
        ] {
            h.observe(&t, &[candidate(a)], &[candidate(b)]);
            assert!(read(&h).is_empty());
        }
        let mut wrong = candidate(Regular);
        wrong.decode.itone[10] ^= 1;
        h.observe(&t, &[wrong.clone()], &[wrong]);
        assert!(read(&h).is_empty());
    }
}
