//! Slot and candidate memory ports. Source: ft8rs lib_jtdx/mod.rs
//! (odd/even, QSO, SD, AGC and average DT), ft8b/state.rs (signal banks).
use super::*;
use ft8b::{Ft8bCandidateContext, LastRxMsgText};
use sync8::SyncCandidate;

fn input_view(dd8: &mut [f32], normalized: &[f32]) {
    // JTDX jt9a.f90 uses the signed PCM scale. Refill the entire private
    // window including the tail when the source has less than one slot.
    dd8.copy_from_slice(&crate::foundation::dd8(normalized, dd8.len()));
}

impl Frame<'_> {
    pub(super) fn prepare(&mut self, audio: &[f32]) {
        let lane = self.program;
        let persistent = lane.enabled(Stage::History) && !lane.sic();
        let owner = &mut *self.owner;
        if persistent {
            #[cfg(any(test, feature = "receiver-lab"))]
            checkpoint::capture(owner, &lane, "before");
        }
        lane.run(Stage::View, || input_view(&mut owner._state.dd8, audio));
        lane.run(Stage::Begin, || {
            owner.last_provenance.clear();
            let advance = || {
                rotate_odd_even_memory(&mut owner._state, self.interval);
                reset_decode_arrays(&mut owner._state);
                prepare_qso_memory(&owner._config, &mut owner._state, self.interval);
            };
            // A cold owner must still initialize scratch and interval parity.
            if persistent {
                lane.run(Stage::History, advance);
            } else {
                lane.run(Stage::Context, advance);
            }
        });
        // Even the raw view must initialize the native band and AGC flags.
        let stage = if lane.agc() { Stage::Agc } else { Stage::View };
        // Session writes follow lib_jtdx/mod.rs::apply_agc_state. Only DSP is shared.
        lane.run(stage, || {
            let cfg = &owner._config;
            let state = &mut owner._state;
            state.lagcc = cfg.nagcc;
            state.nfawide = cfg.nfa.round() as i32;
            state.nfbwide = cfg.nfb.round() as i32;
            state.lagccbail = false;
            state.forcedt = 0.;
            if state.lagcc || cfg.lforcesync {
                let (pcm, bail, dt) = crate::foundation::AGC.run((
                    state.dd8.to_vec(),
                    state.nfawide,
                    state.nfbwide,
                    cfg.lforcesync,
                ));
                state.dd8.copy_from_slice(&pcm);
                state.lagccbail = bail;
                state.forcedt = dt;
            }
        });
    }

    pub(super) fn finish(&mut self) {
        let owner = &mut *self.owner;
        let mycall = normalized_context_call(owner._config.mycall.as_deref()).is_some();
        for bank in &mut owner.ft8b_workspaces {
            bank.finish_slot(
                self.interval == IntervalKind::Even,
                self.interval == IntervalKind::Odd,
                mycall,
                owner._state.lqsomsgdcd,
            );
        }
        update_avexdt_after_slot(&owner._config, &mut owner._state, &self.decoded);
        if self.program.enabled(Stage::History) && !self.program.sic() {
            #[cfg(any(test, feature = "receiver-lab"))]
            checkpoint::capture(owner, &self.program, "after");
        }
    }

    /// Build this on demand, never in bulk at scan time. A preceding decode
    /// can consume an SD hint or change the QSO state within the same pass.
    pub(super) fn context(
        &self,
        window: &passes::Window,
        candidate: SyncCandidate,
    ) -> Ft8bCandidateContext {
        let cfg = &window.config;
        let state = &self.owner._state;
        let sd = find_sd_candidate(state, self.interval, candidate.freq, candidate.dt);
        let last = state.lastrxmsg.lstate.then_some(&state.lastrxmsg);
        Ft8bCandidateContext {
            ipass: window.pass.ipass,
            npass: window.total,
            lsubtract: self.program.enabled(Stage::Cancel) && window.subtract(),
            lhighsens: window.high_sensitivity(candidate.sync),
            lcqcand: candidate.lcq(),
            levenint: self.interval == IntervalKind::Even,
            loddint: self.interval == IntervalKind::Odd,
            lqsomsgdcd: state.lqsomsgdcd,
            lft8sdec: state.lft8sdec,
            stophint: cfg.stophint,
            nlasttx: cfg.nQSOProgress,
            call_dt_xdt: call_dt_xdt(state, cfg, self.interval),
            sd_msg: sd.map(|(_, entry)| LastRxMsgText::from_str(&entry.msg)),
            sd_index: sd.map(|(index, _)| index),
            sd_lcq: sd.is_some_and(|(_, entry)| is_cq_like(&entry.msg)),
            last_rx_msg: last.map(|entry| LastRxMsgText::from_str(&entry.lastmsg)),
            last_rx_xdt: last.map(|entry| entry.xdt),
            last_rx_is_rrr: last_rx_is_rrr(cfg, state),
        }
    }
}
