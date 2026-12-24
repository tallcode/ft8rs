//! Admission, publication, and memory update are separate stages. Source:
//! ft8rs lib_jtdx/mod.rs (deep decode policy, special messages, hash rules)
//! and lib_jtdx/history.rs (native QSO hints).

use super::*;
use ft8b::{Ft8bCandidateContext, Ft8bDecodeResult};

impl Frame<'_> {
    pub(super) fn dispatch(
        &mut self,
        window: &passes::Window,
        peak: sync8::SyncCandidate,
        context: Ft8bCandidateContext,
        hit: Ft8bDecodeResult,
    ) -> Result<(), String> {
        let lane = self.program;
        let cfg = &window.config;
        let variants = lane.run(Stage::Admit, || {
            if rejects_special_deep_decode(cfg, &self.owner._state, &hit) {
                Vec::new()
            } else {
                result_variants(hit)
            }
        });
        for hit in variants {
            // The original marks consumed deep hints even for duplicates.
            let accept = lane.run(Stage::Admit, || {
                let state = &mut self.owner._state;
                match hit.source {
                    DecodeSource::Ft8s => state.lft8sdec = true,
                    DecodeSource::Ft8sd => {
                        clear_sd_candidate(state, self.interval, context.sd_index)
                    }
                    DecodeSource::Regular => {}
                }
                !is_duplicate_decode(state, cfg, &hit, window.section.numthreads)
            });
            if !accept {
                continue;
            }
            let row = lane.run(Stage::Write, || self.remember(window, &hit, peak.sync));
            // Preserve streaming failure semantics. An interrupted callback
            // must never commit this row into the subsequent duplicate check.
            lane.run(Stage::Emit, || (self.emit)(&row))?;
            #[cfg(any(test, feature = "receiver-lab"))]
            if crate::capture::enabled() {
                lane.note(
                    Stage::Emit,
                    json!({
                        "row": &row, "source": hit.source, "iaptype": hit.iaptype,
                        "sd_index": context.sd_index, "lsubtract": context.lsubtract,
                    }),
                );
            }
            lane.run(Stage::Write, || {
                self.decoded.push(row.decode.clone());
                self.owner.last_provenance.push(row);
                update_deep_false_state(cfg, &mut self.owner._state, &hit);
                save_decode_state(&mut self.owner._state, &hit);
            });
        }
        Ok(())
    }

    fn remember(&mut self, window: &passes::Window, hit: &Ft8bDecodeResult, sync: f32) -> Row {
        let cfg = &window.config;
        let mycall = cfg.mycall.as_deref();
        let owner = &mut *self.owner;
        owner.ft8b_workspaces[window.section.index].remember_decoded_message(
            &hit.msg37,
            hit.freq,
            hit.dt + 0.5, // only this signal bank expects absolute start
            mycall.unwrap_or_default(),
            is_standard_context_call(mycall),
        );
        let decode = StreamDecodedMessage {
            freq: f64::from(hit.freq),
            dt: f64::from(hit.dt),
            snr: f64::from(hit.snr),
            sync: f64::from(sync),
            msg: hit.msg37.clone(),
            itone: hit.itone,
        };
        let saved = collect_book(&owner.book, &decode.msg);
        if hit.source == DecodeSource::Regular && hit.iaptype == 0 {
            owner.regular_hash_calls.extend(saved);
        }
        let hints = HistoryHints::new(hit, is_focused_qso_decode(cfg, &decode));
        update_qso_memory(cfg, &mut owner._state, &decode, self.interval, hints);
        let row = Row {
            decode,
            provenance: jtdx_stream_provenance(hit),
        };
        self.program.history_update(|| {
            JtdxCheckpoint::Row(Box::new(JtdxConfirmed {
                row: row.clone(),
                hints,
            }))
        });
        row
    }
}
