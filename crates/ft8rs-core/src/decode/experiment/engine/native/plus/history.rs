//! B24 自研同序列历史调度. Private child of session::stages.
//! Reference contracts: ft8rs 7271a73 lib_wsjtx_plus/session.rs,
//! ft8/{ft8_a7.rs,ft8_a8d.rs}. Only regular, A7 and A8 decodes enter
//! history. Compatibility, older and retry ports receive a committed view.
use super::*;
use crate::decode::lib_wsjtx_plus::ft8_decode::recover_rr73;

#[derive(Default)]
struct Memory {
    save: Vec<A7SaveEntry>,
    hits: Vec<ApDecodeResult>,
    missed: Vec<Vec<A7Recovery>>,
    cache: Option<ApDownsampleCache>,
}

fn a7_row(r: &ApDecodeResult) -> StreamDecodedMessage {
    StreamDecodedMessage {
        freq: r.freq,
        dt: r.dt,
        snr: r.snr,
        msg: r.msg.clone(),
        sync: 0.,
        itone: [0; 79],
    }
}

impl Memory {
    fn admit(
        &mut self,
        owner: &History,
        state: &mut StreamSlotDecodeState,
        row: StreamDecodedMessage,
        save_at: f64,
        source: StreamDecodeProvenance,
        emit: &mut impl FnMut(&StreamDecodedWithProvenance),
    ) {
        if let Some(saved) = ft8_a7_save_entry_from_parts(&row.msg, save_at, row.dt) {
            self.save.push(saved);
        }
        if state.seen.insert(normal(&row.msg)) {
            collect_book(&owner.0.book, &row.msg);
            owner
                .1
                .run(Stage::Emit, || {
                    emit_decode(&mut state.merged, row, source, &mut |r| {
                        emit(r);
                        Ok(())
                    })
                })
                .expect("infallible B assisted sink");
        }
    }

    fn a7(
        &mut self,
        owner: &History,
        state: &mut StreamSlotDecodeState,
        window: &regular::Output,
        emit: &mut impl FnMut(&StreamDecodedWithProvenance),
    ) {
        let History(s, lane) = owner;
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&lane,);
        let candidates = suppress_previous_a7_entries(&s.a7[s.jseq][0], &self.save);
        if candidates.is_empty() {
            return;
        }
        let cache = ApDownsampleCache::new(&window.residual);
        let mut distinct = HashSet::new();
        for entry in &candidates {
            let (hit, recovery) = decode_a7_from_saved_entry_with_adapter_retries(
                &cache,
                entry,
                &window.sbase,
                s.params.wsjtx_plus_compatibility,
            );
            match hit {
                Some(r) if distinct.insert(normal(&r.msg)) => {
                    self.admit(
                        owner,
                        state,
                        a7_row(&r),
                        r.freq,
                        StreamDecodeProvenance::A7Memory,
                        emit,
                    );
                    self.hits.push(r)
                }
                None if !recovery.is_empty() => self.missed.push(recovery),
                _ => {}
            }
        }
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            lane.note(
                Stage::A7,
                serde_json::json!({"eligible":candidates.len(),
                "hits":self.hits.len(),"compatibility_groups":self.missed.len()}),
            );
        }
        self.cache = Some(cache)
    }
}

impl History {
    pub(super) fn assist(
        &mut self,
        state: &mut StreamSlotDecodeState,
        window: regular::Output,
        emit: &mut impl FnMut(&StreamDecodedWithProvenance),
    ) -> Option<FinalSlotWork> {
        let lane = self.1;
        let mut memory = Memory {
            save: state
                .early_results
                .iter()
                .chain(&window.messages)
                .filter_map(ft8_a7_save_entry)
                .collect(),
            ..Memory::default()
        };
        let p = &self.0.params;
        let allowed = p.lft8apon && !matches!(p.ncontest, 6 | 7);
        let compat = p.wsjtx_plus_compatibility;
        if allowed && lane.enabled(Stage::A7) {
            lane.run(Stage::A7, || memory.a7(self, state, &window, emit));
        }
        let (a8, alternate) = if lane.enabled(Stage::A8)
            && self
                .0
                .wsjtx_a8_allowed(&state.early_results, &window.messages, &memory.hits)
        {
            let my = p.mycall.as_deref().unwrap_or_default();
            let his = p.hiscall.as_deref().unwrap_or_default();
            let standard = crate::decode::packjt77::is_stdcall_suffix;
            lane.run(Stage::A8, || {
                ft8_a8d_result(
                    &window.residual,
                    my,
                    his,
                    p.hisgrid.as_deref().unwrap_or_default(),
                    p.nfqso,
                    compat && standard(my) && standard(his),
                )
            })
        } else {
            (None, None)
        };
        if let Some(r) = a8 {
            let row = StreamDecodedMessage {
                msg: r.msg,
                freq: r.freq,
                dt: r.dt,
                snr: r.snr,
                sync: 10.,
                itone: r.itone,
            };
            memory.admit(
                self,
                state,
                row,
                p.nfqso,
                StreamDecodeProvenance::A8List,
                emit,
            );
        }

        // Close the memory transaction before emitting any recovery. The
        // native peer snapshot can still be committed by its owner later.
        lane.run(Stage::Write, || {
            let parity = self.0.jseq;
            self.0.a7[parity][1] = memory.save;
            self.0.jseq = 1 - parity;
        });
        if compat {
            lane.run(Stage::Compat, || {
                let mut deliver = |row| {
                    push_compatibility_decode(state, row, &mut |r| {
                        lane.run(Stage::Emit, || emit(r));
                        Ok(())
                    })
                    .expect("infallible B compatibility sink")
                };
                for group in memory.missed {
                    if let Some(r) = group.into_iter().find_map(A7Recovery::recover) {
                        deliver(a7_row(&r));
                    }
                }
                if let Some(r) = alternate.and_then(|a| a.recover()) {
                    deliver(StreamDecodedMessage {
                        msg: r.msg,
                        freq: r.freq,
                        dt: r.dt,
                        snr: r.snr,
                        sync: 10.,
                        itone: r.itone,
                    });
                }
                self.rr73(state, &window.residual, emit);
            });
        }
        let repeat = allowed && window.retry.is_some() && self.0.repeat_history.is_some();
        let older = allowed
            && state
                .timestamp
                .as_ref()
                .is_some_and(|t| !self.0.older_a7_entries(t).is_empty());
        if !older && window.retry.is_none() {
            return None;
        }
        let repeat_audio = repeat.then(|| window.residual.clone());
        let older_a7 = older.then_some(match memory.cache {
            Some(cache) => OlderA7Audio::Cached(cache),
            None => OlderA7Audio::Residual(window.residual),
        });
        Some(FinalSlotWork {
            retry: window.retry,
            sbase: window.sbase,
            repeat_audio,
            older_a7,
        })
    }

    fn rr73(
        &self,
        state: &mut StreamSlotDecodeState,
        residual: &[f64],
        emit: &mut impl FnMut(&StreamDecodedWithProvenance),
    ) {
        let Some(target) = self.0.fine_rr73_target() else {
            return;
        };
        if state.merged.iter().any(|row| {
            row.msg.ends_with(" RR73")
                && row
                    .msg
                    .split_whitespace()
                    .nth(1)
                    .is_some_and(|c| c.eq_ignore_ascii_case(target))
        }) {
            return;
        }
        let p = &self.0.params;
        if let Some(row) = recover_rr73(residual, p.nfqso, p.nfa..=p.nfb, target, None, || {}) {
            push_compatibility_decode(state, row, &mut |r| {
                self.1.run(Stage::Emit, || emit(r));
                Ok(())
            })
            .expect("infallible B RR73 sink")
        }
    }
}
