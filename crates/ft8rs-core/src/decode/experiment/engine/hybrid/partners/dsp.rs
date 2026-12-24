//! ft8rs 7271a73 decode/experiment/{receiver,field/mod}.rs and
//! decode/hybrid/{field,tail}.rs. No second DSP implementation. The preview
//! must recheck its fit against the sealed native rows. This receiver sends
//! callbacks straight to the common gate, never to the seed or history bus.
use super::*;
use crate::decode::experiment::{self, receiver::Prepared, ExperimentInput};
pub(super) fn field_rows(
    worker: field::Worker<'_>,
    out: &Output,
) -> (Value, crate::decode::experiment::FieldDiagnostics) {
    let d = worker.finish(|r| send(out, &r, "exp/field")).unwrap();
    (
        json!({"ms":d.elapsed.as_secs_f64()*1000.,"history":d.history_senders,"blind":d.blind_calls,"fade":d.fade_calls,"ap":d.ap_calls,"ap_accepted":d.ap_accepted,"exhausted":d.exhausted}),
        d,
    )
}
#[allow(clippy::too_many_arguments)]
pub(super) fn finish(
    prepared: Option<Prepared>,
    baseline: Vec<StreamDecodedMessage>,
    audio: &[f32],
    config: &StreamDecodeConfig,
    deadline: Instant,
    cache: &Cache,
    out: &Output,
    active: Option<mpsc::Sender<()>>,
    protect_tail: bool,
    switches: [bool; 3],
    diagnostics: &mut ExperimentDiagnostics,
) -> Value {
    let start = Instant::now();
    // A prepared waveform pass already owns its work buffers. Avoid a
    // second private copy when no terminal pass needs the original slot.
    let owned = if prepared.is_none() || switches.iter().any(|&on| on) {
        audio.to_vec()
    } else {
        Vec::new()
    };
    let mut emit = |r: &StreamDecodedMessage| send(out, r, "exp/wave");
    let mut info = json!({"snapshot":baseline.len(),"preview":prepared.is_some()});
    let d = if let Some(work) = prepared {
        work.finish(&baseline, |_| {}, &mut emit)
    } else {
        experiment::decode(
            ExperimentInput {
                samples: &owned,
                baseline: &baseline,
                low: config.nfa,
                high: config.nfb,
                deadline,
            },
            &mut emit,
        )
    };
    let _tail = active.filter(|_| protect_tail);
    info["wave_ms"] = json!(ms(start));
    info["wave_fec"] = json!(d.fec_calls);
    info["tail_enabled"] = json!(switches);
    let d = if switches == [false; 3] {
        d
    } else {
        let job = tail::Job {
            samples: &owned,
            baseline,
            config,
            deadline,
            cache,
            previous: d,
        };
        let emit = |pass, r: &StreamDecodedMessage| {
            send(out, r, source(pass));
            true
        };
        if switches == [true; 3] {
            // Original scheduler and budget semantics for the full stack.
            let previous = job.previous.clone();
            job.run(emit).unwrap().unwrap_or(previous)
        } else {
            run_subset(job, switches, emit).unwrap()
        }
    };
    info["ms"] = json!(ms(start));
    info["deadline_hit"] = json!(Instant::now() >= deadline);
    info["budget_exhausted"] = json!(d.budget_exhausted);
    info["fec"] = json!(d.fec_calls);
    *diagnostics = d;
    info
}

// B21.2. Select only the requested terminal calls in the same order as
// ft8rs 7271a73 decode/hybrid/tail.rs::Job::run. The underlying DSP, FEC
// limits and deadline checks all belong to the existing experiment module.
fn source(pass: tail::Pass) -> &'static str {
    use tail::Pass::*;
    match pass {
        Impulse => "exp/impulse",
        Drift => "exp/drift",
        Polar => "exp/polar",
    }
}

fn selected(switches: [bool; 3]) -> impl Iterator<Item = tail::Pass> {
    use tail::Pass::*;
    [Impulse, Drift, Polar]
        .into_iter()
        .zip(switches)
        .filter_map(|(pass, on)| on.then_some(pass))
}

fn run_subset(
    job: tail::Job<'_>,
    switches: [bool; 3],
    mut emit: impl FnMut(tail::Pass, &StreamDecodedMessage) -> bool,
) -> Result<ExperimentDiagnostics, String> {
    let tail::Job {
        samples,
        baseline,
        config,
        deadline,
        cache,
        mut previous,
    } = job;
    let input = || ExperimentInput {
        samples,
        baseline: &baseline,
        low: config.nfa,
        high: config.nfb,
        deadline,
    };
    for pass in selected(switches) {
        let mut live = true;
        let mut forward = |row: &StreamDecodedMessage| live &= emit(pass, row);
        let report = guard_worker(|| {
            use tail::Pass::*;
            Ok(match pass {
                Impulse => experiment::recover_impulses(
                    samples,
                    config.nfa,
                    config.nfb,
                    deadline,
                    &previous,
                    &mut forward,
                ),
                Drift => experiment::recover_drift(input(), &previous, &mut forward),
                Polar => experiment::recover_polar(
                    cache,
                    input(),
                    experiment::PolarApContext {
                        enabled: config.lft8apon,
                        mycall: config.mycall.as_deref(),
                        hiscall: config.hiscall.as_deref(),
                        tails: matches!(config.nQSOProgress, 3 | 4),
                        frequency: config.nfqso,
                        width: config.napwid,
                    },
                    &previous,
                    &mut forward,
                ),
            })
        })?;
        // Reports are cumulative. Declining a pass must never reset the
        // waveform budget or permit recovered rows to enter the baseline.
        if let Some(next) = report {
            previous = next;
        }
        if !live {
            break;
        }
    }
    Ok(previous)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b21_terminal_switches_preserve_order_and_labels() {
        let labels = ["exp/impulse", "exp/drift", "exp/polar"];
        for bits in 0u8..8 {
            let switches = [bits & 1 != 0, bits & 2 != 0, bits & 4 != 0];
            let actual: Vec<_> = selected(switches).map(source).collect();
            let expected: Vec<_> = labels
                .into_iter()
                .enumerate()
                .filter_map(|(i, label)| (bits & (1 << i) != 0).then_some(label))
                .collect();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn b21_terminal_decline_retains_waveform_budget() {
        let cfg = StreamDecodeConfig::default();
        let cache = Cache::default();
        let previous = ExperimentDiagnostics {
            fec_calls: 13,
            ..ExperimentDiagnostics::default()
        };
        let job = tail::Job {
            samples: &[],
            baseline: vec![],
            config: &cfg,
            deadline: Instant::now(),
            cache: &cache,
            previous,
        };
        let result = run_subset(job, [true, false, true], |_, _| panic!("empty input")).unwrap();
        assert_eq!(result.fec_calls, 13);
    }
}
