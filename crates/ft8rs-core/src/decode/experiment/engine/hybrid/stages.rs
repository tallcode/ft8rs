//! Private staged reception adapter mounted by the Plus session.
//! Reference contracts: ft8rs 7271a73 lib_wsjtx_plus/session.rs (41/47/50,
//! progressive subtraction, hash book writes) and decode/hybrid/mod.rs
//! (isolated recovery context). Storage is native, sequencing belongs to B.
//! No whole session, complete window or final-pass decoder is called.
use super::*;
use crate::decode::lib_wsjtx_plus::ft8_decode::b24 as regular;
use crate::native::{Lane, Stage};
use crate::plan::PlusStages;

#[path = "../native/plus/history.rs"]
mod memory;
#[path = "../native/plus/post.rs"]
mod post;

pub(crate) struct History(StreamDecodeSession, Lane);
pub(crate) struct Pending(StreamSlotDecodeState);

impl History {
    #[cfg(test)]
    pub(crate) fn new(stages: PlusStages) -> Self {
        Self::configured(stages, Lane::plus(stages))
    }
    pub(crate) fn configured(stages: PlusStages, program: Lane) -> Self {
        Self::for_stream(stages, program, &StreamDecodeConfig::default())
    }
    pub(crate) fn for_stream(stages: PlusStages, program: Lane, base: &StreamDecodeConfig) -> Self {
        let settings = StreamDecodeConfig {
            profile: DecodeProfile::WsjtxPlus,
            cooperative_realtime: true,
            lft8apon: stages.ap,
            wsjtx_plus_compatibility: stages.compatibility,
            wsjtx_plus_candidate_retry: stages.retry,
            ..base.clone_for_profile_wsjt_x()
        };
        let mut state = StreamDecodeSession::new(settings);
        state.older_a7 = stages.older.then(Box::default);
        state.repeat_history = stages.repeat.then(Box::default);
        Self(state, program)
    }

    /// Independent, single-slot recovery. No compatibility pass, retry,
    /// transported memory or reciprocal write to the original owner.
    pub(crate) fn for_sic(program: Lane) -> Self {
        let settings = StreamDecodeConfig {
            profile: DecodeProfile::Wsjtx,
            lft8apon: program.ap(),
            cooperative_realtime: true,
            wsjtx_plus_compatibility: false,
            wsjtx_plus_candidate_retry: false,
            ..Default::default()
        };
        Self(StreamDecodeSession::new(settings), program)
    }

    pub(crate) fn commit_native(
        &mut self,
        utc: &SlotTimestamp,
        snapshot: crate::decode::hybrid::partners::NativeSnapshot,
    ) {
        self.0.add_a7_rows(utc, snapshot.rows());
    }

    fn regular(
        &mut self,
        state: &mut StreamSlotDecodeState,
        band: usize,
        retry: bool,
        emit: &mut impl FnMut(&StreamDecodedWithProvenance),
    ) -> regular::Output {
        let Self(s, lane) = self;
        let mut options = s.ft8_decode_options(band);
        if band == 50 {
            options.initial_messages = state.early_results.iter().map(|d| d.msg.clone()).collect();
        }
        regular::search(*lane, &state.work, options, retry, |d| {
            push_regular_decode(
                &mut state.seen,
                &mut state.merged,
                &s.book,
                &mut s.regular_hash_calls,
                StreamDecodeProvenance::from_wsjtx_pass(d.ap_type),
                d,
                &mut |row| {
                    emit(row);
                    Ok(())
                },
            )
            .expect("infallible B regular sink");
        })
    }

    pub(crate) fn early(
        &mut self,
        time: &SlotTimestamp,
        samples: &[f32],
        mut emit: impl FnMut(&StreamDecodedWithProvenance),
    ) -> Pending {
        assert_eq!(samples.len(), 41 * NZHSYM_STRIDE);
        let lane = self.1;
        let mut state = lane.run(Stage::Begin, || self.0.start_slot_decode());
        state.timestamp = Some(time.clone());
        lane.run(Stage::View, || {
            view(&mut state.dd0, &mut state.work, samples, 41)
        });
        state.a7_started = self.0.older_a7.is_none() || state.work.iter().any(|&v| v != 0.);
        lane.run(Stage::History, || {
            self.0.ft8_a7_new_slot(Some(time), state.a7_started)
        });
        if lane.enabled(Stage::Early) && state.a7_started && self.0.params.ndepth != 1 {
            state.early_results = self.regular(&mut state, 41, false, &mut emit).messages;
            lane.run(Stage::Write, || {
                self.0.a7[self.0.jseq][1] = state
                    .early_results
                    .iter()
                    .filter_map(ft8_a7_save_entry)
                    .collect();
            });
        }
        Pending(state)
    }

    pub(crate) fn subtract(&self, p: &mut Pending, samples: &[f32]) {
        assert_eq!(samples.len(), 47 * NZHSYM_STRIDE);
        let state = &mut p.0;
        let lane = self.1;
        lane.round(0, 47);
        lane.run(Stage::View, || {
            view(&mut state.dd0, &mut state.dd1, samples, 47)
        });
        state.early_subtracted = vec![false; state.early_results.len()];
        if lane.enabled(Stage::Cancel) {
            for (row, used) in state.early_results.iter().zip(&mut state.early_subtracted) {
                if row.dt < 0.396 {
                    cancel(lane, &mut state.dd1, row, self.0.params.ndepth > 2);
                    *used = true;
                }
            }
        }
        #[cfg(any(test, feature = "receiver-lab"))]
        lane.audio64(&state.dd1);
    }

    fn prepare_final(&mut self, state: &mut StreamSlotDecodeState, samples: &[f32]) -> bool {
        let lane = self.1;
        lane.round(0, 50);
        lane.run(Stage::View, || {
            view(&mut state.dd0, &mut state.work, samples, 50)
        });
        if !self.0.params.nagain && lane.enabled(Stage::Cancel) {
            let prefix = (47 * NZHSYM_STRIDE).min(NMAX);
            state.work[..prefix].copy_from_slice(&state.dd1[..prefix]);
            for (index, row) in state.early_results.iter().enumerate() {
                if !state.early_subtracted.get(index).copied().unwrap_or(false) {
                    cancel(lane, &mut state.work, row, true);
                }
            }
        }
        if !state.a7_started {
            if state.work.iter().all(|&v| v == 0.) {
                self.0.jseq = 1 - self.0.jseq;
                return false;
            }
            lane.run(Stage::History, || {
                self.0.ft8_a7_new_slot(state.timestamp.as_ref(), true)
            });
        }
        true
    }

    fn finish_regular(
        &mut self,
        state: &mut StreamSlotDecodeState,
        samples: &[f32],
        emit: &mut impl FnMut(&StreamDecodedWithProvenance),
    ) -> Option<FinalSlotWork> {
        if !self.prepare_final(state, samples) {
            return None;
        }
        let p = &self.0.params;
        let retain = p.profile == DecodeProfile::WsjtxPlus
            && (p.wsjtx_plus_candidate_retry || self.1.enabled(Stage::Repeat))
            && p.ndepth >= 3
            && p.ncontest == 0
            && !p.nagain
            && samples.len() >= 50 * NZHSYM_STRIDE;
        let window = self.regular(state, 50, retain, emit);
        self.assist(state, window, emit)
    }

    pub(crate) fn late(
        &mut self,
        Pending(mut state): Pending,
        samples: &[f32],
        mut emit: impl FnMut(&str, &StreamDecodedWithProvenance),
        ready: impl FnOnce(),
    ) -> [f64; 4] {
        let start = Instant::now();
        let mut elapsed = [0.; 4];
        let work = self.finish_regular(&mut state, samples, &mut |r| emit("n50", r));
        // Downstream consumers can start before all recovery jobs finish.
        ready();
        elapsed[0] = crate::ms(start);
        if let Some(work) = work {
            self.recover(&mut state, work, &mut elapsed, &mut emit);
        }
        self.1.run(Stage::Finish, || drop(state));
        elapsed
    }
}

fn view(raw: &mut [f64], pcm: &mut [f64], samples: &[f32], window: usize) {
    let (a, b) = windowed(samples, window, raw.len(), pcm.len());
    raw.copy_from_slice(&a);
    pcm.copy_from_slice(&b);
}
use crate::foundation::{Port, Registry};
type WindowInput = (Vec<f32>, usize, usize, usize);
const VIEW: Port<WindowInput, (Vec<f64>, Vec<f64>)> = Port::new("audio.plus");
pub(crate) fn windowed(samples: &[f32], window: usize, n: usize, m: usize) -> (Vec<f64>, Vec<f64>) {
    VIEW.run_shared((samples.to_vec(), window, n, m), 4)
}
pub(crate) fn register(r: &mut Registry) {
    r.add(&VIEW, "plus.nzhsym.v1", |(samples, w, n, m)| {
        let mut raw = vec![0.; *n];
        let mut pcm = vec![0.; *m];
        fill_dd0_from_samples(samples, &mut raw);
        dd0_partial_nzhsym_into(&raw, *w, &mut pcm);
        (raw, pcm)
    });
}

fn cancel(lane: Lane, pcm: &mut Vec<f64>, row: &DecodedMessage, refine: bool) {
    let tones: &[i32; 79] = row.itone[..79].try_into().expect("FT8 tone sequence");
    lane.run(Stage::Cancel, || {
        subtract_ft8_refined(pcm, tones, row.freq, row.dt + 0.5, refine)
    })
}

#[cfg(test)]
#[test]
fn b17_plus_flags_bind_to_native_inputs_without_implicit_coupling() {
    use crate::plan::PlusStages;
    // Check role separation at construction. Actual stage eligibility
    // (including the AP and retry prerequisites of REPEAT) stays native.
    for switch in [
        None,
        Some("ap"),
        Some("compatibility"),
        Some("retry"),
        Some("older"),
        Some("repeat"),
    ] {
        let mut config = serde_json::json!({});
        if let Some(key) = switch {
            config[key] = serde_json::json!(false);
        }
        let flags: PlusStages = serde_json::from_value(config).unwrap();
        let session = History::new(flags).0;
        assert_eq!(session.params.lft8apon, switch != Some("ap"));
        assert_eq!(
            session.params.wsjtx_plus_compatibility,
            switch != Some("compatibility")
        );
        assert_eq!(
            session.params.wsjtx_plus_candidate_retry,
            switch != Some("retry")
        );
        assert_eq!(session.older_a7.is_some(), switch != Some("older"));
        assert_eq!(session.repeat_history.is_some(), switch != Some("repeat"));
        assert!(session.params.cooperative_realtime);
    }
}

#[cfg(test)]
#[test]
fn b24_silent_slot_still_releases_downstream_once_and_preserves_memory() {
    let lane = Lane::plus(PlusStages::default());
    let mut h = History::configured(lane.plus_flags(), lane);
    let t = SlotTimestamp::parse("001500").unwrap();
    let audio = vec![0.; NMAX];
    let mut p = h.early(&t, &audio[..41 * NZHSYM_STRIDE], |_| {
        panic!("unexpected early row")
    });
    assert!(!p.0.a7_started);
    h.subtract(&mut p, &audio[..47 * NZHSYM_STRIDE]);
    let mut releases = 0;
    h.late(
        p,
        &audio,
        |_, _| panic!("unexpected late row"),
        || releases += 1,
    );
    assert_eq!(releases, 1);
    assert!(h.0.a7.iter().flatten().all(Vec::is_empty));
}

#[cfg(test)]
#[test]
fn b24_sic_owns_an_independent_cold_context() {
    let lane = Lane::plus(PlusStages::default());
    let h = History::for_sic(lane.recovery());
    assert!(h.0.params.profile == DecodeProfile::Wsjtx);
    assert!(!h.0.params.wsjtx_plus_compatibility);
    assert!(!h.0.params.wsjtx_plus_candidate_retry);
    assert!(h.0.older_a7.is_none() && h.0.repeat_history.is_none());
}

#[cfg(test)]
#[test]
fn b24_plus_recovery_rows_never_seed_the_next_same_parity_slot() {
    let mut h = History::new(PlusStages::default());
    let mut state = h.0.start_slot_decode();
    let stamp = SlotTimestamp::parse("001500").unwrap();
    h.0.ft8_a7_new_slot(Some(&stamp), true);
    let parity = h.0.jseq;
    state.timestamp = Some(stamp.clone());
    let row = DecodedMessage {
        msg: "CQ K1ABC FN20".into(),
        freq: 800.,
        dt: 0.,
        snr: -3.,
        sync: 8.,
        ap_type: 0,
        itone: vec![2; 79],
    };
    let window = regular::Output {
        messages: vec![row],
        retry: None,
        sbase: vec![],
        residual: vec![],
    };
    assert!(h
        .assist(&mut state, window, &mut |_| panic!("unexpected AP result"))
        .is_none());
    let mut count = 0;
    push_retry_row(
        &mut state,
        StreamDecodedMessage {
            msg: "CQ K2ABC FN21".into(),
            freq: 1512.,
            dt: 0.,
            snr: -20.,
            sync: 9.,
            itone: [3; 79],
        },
        &mut |_| {
            count += 1;
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(count, 1);
    h.0.ft8_a7_new_slot(Some(&stamp.add_seconds(30)), true);
    assert_eq!(h.0.jseq, parity);
    let saved = &h.0.a7[parity][0];
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].msg0.trimmed(), "CQ K1ABC FN20");
}

#[path = "state/plus.rs"]
#[cfg(any(test, feature = "receiver-lab"))]
mod checkpoint;

impl History {
    pub(crate) fn restore_live(&mut self, time: &SlotTimestamp, s: A7Snapshot) {
        self.0.restore_a7(time, s)
    }
    pub(crate) fn live_checkpoint(&self, time: &SlotTimestamp) -> A7Snapshot {
        A7Snapshot(
            self.0.a7[jseq_from_nutc(time.nutc())][1]
                .iter()
                .map(|v| (v.msg0.trimmed(), v.f0, v.dt0))
                .collect(),
        )
    }
}
