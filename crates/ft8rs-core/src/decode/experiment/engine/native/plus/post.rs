//! B24 自研补解调度. Private child of session::stages.
//! Source contracts: ft8rs 7271a73 lib_wsjtx_plus/ft8_decode.rs
//! FinalRetry, session.rs::recover_older_a7, ft8/repeat_retry.rs.
//! The recipe orders consumers. Each sees the committed results of earlier
//! consumers while the regular book, A7 bank and residual stay immutable.
use super::*;

impl History {
    pub(super) fn recover(
        &mut self,
        state: &mut StreamSlotDecodeState,
        mut work: FinalSlotWork,
        elapsed: &mut [f64; 4],
        emit: &mut impl FnMut(&str, &StreamDecodedWithProvenance),
    ) {
        let lane = self.1;
        if let Some(r) = &mut work.retry {
            lane.run(Stage::Retry, || r.sort_peaks());
        }
        for stage in lane.post() {
            let (slot, tag) = match stage {
                Stage::Older if work.older_a7.is_some() => (2, "older"),
                Stage::Repeat if work.repeat_audio.is_some() => (3, "repeat"),
                Stage::LocalRetry | Stage::AdaptiveRetry | Stage::CqRetry
                    if work.retry.is_some() =>
                {
                    (1, "retry")
                }
                _ => continue,
            };
            let start = Instant::now();
            let mut callback = |r: &StreamDecodedWithProvenance| {
                lane.run(Stage::Emit, || emit(tag, r));
                Ok(())
            };
            let result = lane.run(stage, || match stage {
                Stage::LocalRetry => {
                    let retry = work.retry.as_ref().unwrap();
                    for row in retry.recover_local(&work.sbase, &state.merged, None) {
                        push_candidate_retry(state, row, &mut callback)?;
                    }
                    Ok(())
                }
                Stage::AdaptiveRetry => {
                    let base = state.merged.clone();
                    work.retry
                        .as_ref()
                        .unwrap()
                        .recover_adaptive(&work.sbase, &base, None, |row| {
                            push_candidate_retry(state, row, &mut callback)
                        })
                }
                Stage::CqRetry => {
                    let Some(time) = state.timestamp.clone() else {
                        return Ok(());
                    };
                    let bank = &mut self.0.cq_history[jseq_from_nutc(time.nutc())];
                    let previous = bank
                        .as_ref()
                        .filter(|(prior, _)| prior.add_seconds(30) == time)
                        .map(|(_, v)| v);
                    let more = lane
                        .post()
                        .skip_while(|&s| s != Stage::CqRetry)
                        .skip(1)
                        .any(|s| matches!(s, Stage::LocalRetry | Stage::AdaptiveRetry));
                    let retry = if more {
                        regular::fork_retry(work.retry.as_ref().unwrap())
                    } else {
                        work.retry.take().unwrap()
                    };
                    let base = state.merged.clone();
                    let next = retry.recover_cq(previous, &work.sbase, &base, None, |row| {
                        push_candidate_retry(state, row, &mut callback)
                    })?;
                    *bank = next.map(|fft| (time, fft));
                    Ok(())
                }
                Stage::Older => self.0.recover_older_a7(
                    state,
                    work.older_a7.take().unwrap(),
                    &work.sbase,
                    None,
                    &mut callback,
                ),
                Stage::Repeat => {
                    let audio = work.repeat_audio.take().unwrap();
                    if let (Some(repeat), Some(time)) =
                        (&mut self.0.repeat_history, &state.timestamp)
                    {
                        let params = &self.0.params;
                        let rows = repeat.recover(
                            time,
                            &audio,
                            &state.merged,
                            &work.sbase,
                            params.nfa..=params.nfb,
                            Instant::now() + repeat_retry::BUDGET,
                        );
                        for row in rows {
                            push_retry_row(state, row, &mut callback)?;
                        }
                    }
                    Ok(())
                }
                _ => unreachable!("invalid Plus recovery stage"),
            });
            result.expect("infallible B recovery sink");
            elapsed[slot] += crate::ms(start);
        }
    }
}
