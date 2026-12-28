//! Ordered, terminal work. Every JTDX trial forks the same pre-slot snapshot.
//! A single SIC residual and the linear exclusion list are slot-local dependencies.
use super::{exp, fork, AudioView, Engine, Hit, Input, Jtdx, Row, Slot, Source, Wsjtx};
use super::{native::Observation, VerifiedHit};
use crate::decode::ft4::{subtract::subtract, Native};
use crate::HashCallBook;
use rustfft::FftPlanner;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Pass {
    Late,
    Cancel,
    ShiftW(usize),
    ShiftJ(usize),
    Linear,
    Coherent,
    Quadratic,
}

fn plan(slot: Slot<'_>, has_native: bool) -> impl Iterator<Item = Pass> {
    use Pass::*;
    let retry = slot.cfg.wsjtx_plus_candidate_retry;
    let sic = slot.cfg.hybrid_sic && has_native;
    let exp = slot.cfg.hybrid_experiment;
    let len = slot.pcm.len();
    [
        Late,
        Cancel,
        ShiftW(4200),
        ShiftW(2100),
        ShiftW(750),
        ShiftJ(1550),
        Linear,
        Coherent,
        Quadratic,
    ]
    .into_iter()
    .filter(move |p| match p {
        Late => retry && len.min(90_000) > Wsjtx::N,
        Cancel => sic,
        ShiftW(_) => retry && len >= Wsjtx::N,
        ShiftJ(_) => retry && len >= Jtdx::N,
        Linear | Coherent | Quadratic => exp,
    })
}

fn residual(slot: Slot<'_>, native: &[Hit]) -> Option<Vec<f32>> {
    let mut samples = vec![0.; Jtdx::N];
    let n = samples.len().min(slot.pcm.len());
    samples[..n].copy_from_slice(&slot.pcm[..n]);
    let mut fft = FftPlanner::new();
    for (i, hit) in native.iter().enumerate() {
        if slot.expired() {
            return None; // never expose a partial subtraction
        }
        if native[..i].iter().any(|h| h.code == hit.code) {
            continue;
        }
        let d = &hit.row.decode;
        subtract(
            &mut samples,
            &hit.code,
            d.freq as f32,
            d.dt as f32 + 0.5,
            &mut fft,
        );
    }
    Some(samples)
}

// A worker owns its solver, mutable PCM and pre-slot call book. Only
// the caller applies the supplemental gates or touches Delivery. A later
// view can finish early but cannot publish, cancel or seed another view.
enum Lane {
    W(Wsjtx),
    J(Jtdx),
}

impl Lane {
    fn drive(
        &mut self,
        engine: &mut Engine,
        slot: Slot<'_>,
        view: AudioView<'_>,
        emit: impl FnMut(Observation) -> Result<(), String>,
    ) -> Result<(), String> {
        match self {
            Self::W(w) => engine.drive(w, slot.cfg, view, emit),
            Self::J(j) => engine.drive(j, slot.cfg, view, emit),
        }
    }
}

fn independent(
    engine: &mut Engine,
    slot: Slot<'_>,
    mut jobs: Vec<(Lane, AudioView<'_>)>,
    mut accept: impl FnMut(AudioView<'_>, Observation) -> Result<(), String>,
) -> Result<(), String> {
    let width = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4);
    let mut pending = &mut jobs[..];
    while !pending.is_empty() && !slot.expired() {
        // Keep the first view on the caller. A worker launch failure leaves
        // that view and the remaining suffix queued for the next iteration.
        let count = std::thread::scope(|scope| -> Result<usize, String> {
            let ((first, view), more) = pending.split_first_mut().unwrap();
            let mut lanes = Vec::new();
            for (lane, input) in more.iter_mut().take(width - 1) {
                if slot.expired() {
                    break;
                }
                let input = *input;
                let (tx, rx) = std::sync::mpsc::channel();
                let handle = std::thread::Builder::new().spawn_scoped(scope, move || {
                    let mut private = Engine::default();
                    lane.drive(&mut private, slot, input, move |hit| {
                        tx.send(hit).map_err(|_| String::from("receiver closed"))
                    })?;
                    Ok::<_, String>(private.pool)
                });
                let Ok(handle) = handle else { break };
                lanes.push((input, rx, handle));
            }
            let count = 1 + lanes.len();
            let mut local = Engine::default();
            first.drive(&mut local, slot, *view, |hit| accept(*view, hit))?;
            engine.pool.append_native(local.pool);
            for (input, rx, handle) in lanes {
                if slot.expired() {
                    break;
                }
                for hit in rx {
                    accept(input, hit)?;
                }
                let pool = handle.join().map_err(|_| "recovery worker panicked")??;
                engine.pool.append_native(pool);
            }
            Ok(count)
        })?;
        pending = &mut pending[count..];
    }
    Ok(())
}

fn drift(
    engine: &mut Engine,
    slot: Slot<'_>,
    book: &HashCallBook,
    pcm: &[f32],
    curved: bool,
    mut accept: impl FnMut(&[f32], Observation) -> Result<(), String>,
) -> Result<(), String> {
    let mut views = Vec::new();
    let mut index = 0;
    let mut flush = |views: &mut Vec<Vec<f32>>| -> Result<(), String> {
        let jobs = views
            .iter()
            .map(|pcm| {
                let input = if curved {
                    Input::Quadratic(index)
                } else {
                    Input::Linear(index)
                };
                index += 1;
                (Lane::W(Wsjtx(book.clone_book())), AudioView { input, pcm })
            })
            .collect();
        independent(engine, slot, jobs, |view, hit| accept(view.pcm, hit))?;
        views.clear();
        Ok(())
    };
    exp::compensate_drift(pcm, curved, slot.deadline, |corrected| {
        views.push(corrected.to_vec());
        if views.len() == 4 {
            flush(&mut views)?;
        }
        Ok(())
    })?;
    if !views.is_empty() {
        flush(&mut views)?;
    }
    Ok(())
}

pub(super) fn run(
    engine: &mut Engine,
    slot: Slot<'_>,
    book: &HashCallBook,
    snapshot: Jtdx,
    native: &[Hit],
    mut emit: impl FnMut(VerifiedHit<'_>) -> Result<(), String>,
) -> Result<Option<Vec<f32>>, String> {
    use Pass::*;
    let Slot { cfg, pcm, deadline } = slot;
    let mut cancelled = None;
    let mut linear = Vec::new();
    let wsjtx = || Wsjtx(book.clone_book());
    let mut passes = plan(slot, !native.is_empty()).peekable();
    while let Some(pass) = passes.next() {
        if slot.expired() {
            break;
        }
        match pass {
            Late => {
                // Same Plus end window, without the supplemental shifted-trial gate.
                let end = pcm.len().min(90_000);
                let shift = end - Wsjtx::N;
                let view = AudioView {
                    input: Input::Window(shift),
                    pcm: &pcm[shift..end],
                };
                engine.drive(&mut wsjtx(), cfg, view, |Observation { mut hit, ap }| {
                    hit.row.decode.dt += shift as f64 / 12000.;
                    hit.row.provenance = Source::CandidateRetry;
                    emit(VerifiedHit::Trial(&hit, ap))
                })?;
            }
            Cancel => {
                let Some(audio) = residual(slot, native) else {
                    break;
                };
                let mut publish = |Observation { mut hit, ap }| {
                    hit.row.provenance = Source::CooperativeRecovery;
                    emit(VerifiedHit::Trial(&hit, ap))
                };
                let view = AudioView {
                    input: Input::Residual,
                    pcm: &audio,
                };
                engine.drive(&mut wsjtx(), cfg, view, &mut publish)?;
                if !slot.expired() {
                    engine.drive(&mut fork(&snapshot), cfg, view, publish)?;
                }
                cancelled = Some(audio);
            }
            ShiftW(_) | ShiftJ(_) => {
                let mut group = vec![pass];
                while let Some(p) = passes.next_if(|p| matches!(p, ShiftW(_) | ShiftJ(_))) {
                    group.push(p);
                }
                let jobs = group
                    .into_iter()
                    .map(|pass| {
                        let (shift, lane) = match pass {
                            ShiftW(n) => (n, Lane::W(wsjtx())),
                            ShiftJ(n) => (n, Lane::J(fork(&snapshot))),
                            _ => unreachable!(),
                        };
                        (
                            lane,
                            AudioView {
                                input: Input::Window(shift),
                                pcm: &pcm[shift..],
                            },
                        )
                    })
                    .collect();
                independent(engine, slot, jobs, |view, Observation { mut hit, ap }| {
                    let Input::Window(shift) = view.input else {
                        unreachable!()
                    };
                    hit.row.decode.dt += shift as f64 / 12000.;
                    if cfg.hybrid_experiment
                        && !exp::Trial::Shifted.supported(pcm, &hit, native, deadline)
                    {
                        return Ok(());
                    }
                    hit.row.provenance = Source::CandidateRetry;
                    emit(VerifiedHit::Trial(&hit, ap))
                })?;
            }
            Linear => drift(
                engine,
                slot,
                book,
                pcm,
                false,
                |corrected, Observation { mut hit, ap }| {
                    let d = &hit.row.decode;
                    if native.iter().any(|h| {
                        (h.row.decode.freq - d.freq).abs() < 5.
                            && (h.row.decode.dt - d.dt).abs() < 0.048
                    }) || !exp::Trial::Linear.supported(corrected, &hit, native, deadline)
                    {
                        return Ok(());
                    }
                    // Even a duplicate excludes this carrier from the edge retry.
                    linear.push(d.freq as f32);
                    hit.row.provenance = Source::Experiment;
                    emit(VerifiedHit::Trial(&hit, ap))
                },
            )?,
            Coherent => {
                let occupied: Vec<_> = native.iter().map(|h| h.row.decode.freq as f32).collect();
                let input = exp::SearchInput {
                    original: pcm,
                    residual: cancelled.as_deref(),
                    occupied: &occupied,
                    linear: &linear,
                    deadline,
                };
                exp::recover(&mut engine.pool, cfg, book, input, |decode, kind| {
                    emit(VerifiedHit::Special(
                        &Row {
                            decode,
                            provenance: Source::Experiment,
                        },
                        kind,
                    ))
                })?;
            }
            Quadratic => {
                let input = cancelled.as_deref().unwrap_or(pcm);
                drift(
                    engine,
                    slot,
                    book,
                    input,
                    true,
                    |corrected, Observation { mut hit, ap }| {
                        if !exp::standard_message(&hit.row.decode.msg)
                            || native
                                .iter()
                                .any(|h| (h.row.decode.freq - hit.row.decode.freq).abs() < 32.)
                            || !exp::Trial::Quadratic.supported(corrected, &hit, native, deadline)
                        {
                            return Ok(());
                        }
                        hit.row.provenance = Source::Experiment;
                        emit(VerifiedHit::Trial(&hit, ap))
                    },
                )?;
            }
        }
    }
    Ok(cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DecodeMode, StreamDecodeConfig};
    #[test]
    fn dependencies_and_short_windows() {
        use Pass::*;
        let mut cfg = StreamDecodeConfig {
            mode: DecodeMode::Ft4,
            hybrid_experiment: true,
            wsjtx_plus_candidate_retry: true,
            hybrid_sic: true,
            ..Default::default()
        };
        let pcm = vec![0.; 90_000];
        let jobs = |cfg: &StreamDecodeConfig, len, native| {
            plan(
                Slot {
                    cfg,
                    pcm: &pcm[..len],
                    deadline: None,
                },
                native,
            )
            .collect::<Vec<_>>()
        };
        assert_eq!(
            jobs(&cfg, pcm.len(), true),
            [
                Late,
                Cancel,
                ShiftW(4200),
                ShiftW(2100),
                ShiftW(750),
                ShiftJ(1550),
                Linear,
                Coherent,
                Quadratic
            ]
        );
        assert_eq!(
            jobs(&cfg, Wsjtx::N, false),
            [
                ShiftW(4200),
                ShiftW(2100),
                ShiftW(750),
                Linear,
                Coherent,
                Quadratic
            ]
        );
        cfg.wsjtx_plus_candidate_retry = false;
        assert_eq!(
            jobs(&cfg, pcm.len(), true),
            [Cancel, Linear, Coherent, Quadratic]
        );
        cfg.hybrid_experiment = false;
        cfg.hybrid_sic = false;
        assert!(jobs(&cfg, pcm.len(), true).is_empty());
    }
}
