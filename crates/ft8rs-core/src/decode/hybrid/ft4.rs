//! Cross-cancel original FT4 codewords once. Neither retries nor experiments
//! can become cancellation seeds, callbook entries or independent votes.
use crate::decode::{
    experiment::ft4::Trial,
    ft4::{receive, subtract::subtract, Hit, Wsjtx},
    jtdx4::Jtdx,
};
use crate::stream::session::{StreamDecodeProvenance, StreamDecodedWithProvenance as Row};
use crate::{HashCallBook, StreamDecodeConfig};
use rustfft::FftPlanner;
use std::time::Instant;

pub(crate) fn recover(
    cfg: &StreamDecodeConfig,
    book: &HashCallBook,
    mut jtdx: Jtdx,
    samples: &[f32],
    native: &[Hit],
    deadline: Option<Instant>,
    mut emit: impl FnMut(&Row) -> Result<(), String>,
) -> Result<(), String> {
    let expired = || deadline.is_some_and(|t| Instant::now() >= t);
    let shifted = (cfg.wsjtx_plus_candidate_retry && samples.len() >= 73728).then(|| Jtdx {
        book: jtdx.book.clone_book(),
        avexdt: jtdx.avexdt,
    });
    let mut cancelled = None;
    if cfg.hybrid_sic && !native.is_empty() && !expired() {
        let mut residual = vec![0.; 73728];
        for (d, &s) in residual.iter_mut().zip(samples) {
            *d = s;
        }
        let mut fft = FftPlanner::new();
        for (i, hit) in native.iter().enumerate() {
            if expired() {
                return Ok(());
            }
            if native[..i].iter().any(|h| h.code == hit.code) {
                continue;
            }
            let d = &hit.row.decode;
            subtract(
                &mut residual,
                &hit.code,
                d.freq as f32,
                d.dt as f32 + 0.5,
                &mut fft,
            );
        }
        let mut publish = |mut hit: Hit| {
            hit.row.provenance = StreamDecodeProvenance::CooperativeRecovery;
            emit(&hit.row)
        };
        receive(&mut Wsjtx(book.clone_book()), cfg, &residual, &mut publish)?;
        if !expired() {
            receive(&mut jtdx, cfg, &residual, publish)?;
        }
        cancelled = Some(residual);
    }
    // Re-align the original search windows inside the nominal 500 ms
    // lead-in. Restore the UTC time reference for each isolated trial.
    for shift in [4200, 2100, 750] {
        if !cfg.wsjtx_plus_candidate_retry || samples.len() < 72576 || expired() {
            break;
        }
        receive(
            &mut Wsjtx(book.clone_book()),
            cfg,
            &samples[shift..],
            |mut hit| {
                hit.row.decode.dt += shift as f64 / 12000.;
                if cfg.hybrid_experiment
                    && !Trial::Shifted.supported(samples, &hit, native, deadline)
                {
                    return Ok(());
                }
                hit.row.provenance = StreamDecodeProvenance::CandidateRetry;
                emit(&hit.row)
            },
        )?;
    }
    // JTDX uses a different FFT grid. Retry an independent window
    // approximately one quarter of the nominal lead-in later.
    if let Some(mut state) = shifted.filter(|_| !expired()) {
        const SHIFT: usize = 1550;
        receive(&mut state, cfg, &samples[SHIFT..], |mut hit| {
            hit.row.decode.dt += SHIFT as f64 / 12000.;
            if cfg.hybrid_experiment && !Trial::Shifted.supported(samples, &hit, native, deadline) {
                return Ok(());
            }
            hit.row.provenance = StreamDecodeProvenance::CandidateRetry;
            emit(&hit.row)
        })?;
    }
    if cfg.hybrid_experiment && !expired() {
        use crate::decode::experiment::ft4::{compensate_drift, recover, standard_message};
        let mut linear = Vec::new();
        compensate_drift(samples, false, deadline, |corrected| {
            let mut isolated = Wsjtx(book.clone_book());
            receive(&mut isolated, cfg, corrected, |mut hit| {
                // A drift trial of an already decoded carrier is not
                // independent evidence for a different message.
                if native.iter().any(|h| {
                    (h.row.decode.freq - hit.row.decode.freq).abs() < 5.
                        && (h.row.decode.dt - hit.row.decode.dt).abs() < 0.048
                }) {
                    return Ok(());
                }
                if !Trial::Linear.supported(corrected, &hit, native, deadline) {
                    return Ok(());
                }
                linear.push(hit.row.decode.freq as f32);
                hit.row.provenance = StreamDecodeProvenance::Experiment;
                emit(&hit.row)
            })
        })?;
        if !expired() {
            let occupied: Vec<_> = native.iter().map(|h| h.row.decode.freq as f32).collect();
            recover(
                cfg,
                book,
                samples,
                &occupied,
                &linear,
                cancelled.as_deref(),
                deadline,
                |decode| {
                    emit(&Row {
                        decode,
                        provenance: StreamDecodeProvenance::Experiment,
                    })
                },
            )?;
        }
        if !expired() {
            // The last trials should not rediscover strong native carriers
            // under a different frequency law. Use only the native residual.
            let input = cancelled.as_deref().unwrap_or(samples);
            compensate_drift(input, true, deadline, |corrected| {
                receive(&mut Wsjtx(book.clone_book()), cfg, corrected, |mut hit| {
                    if !standard_message(&hit.row.decode.msg)
                        || native
                            .iter()
                            .any(|h| (h.row.decode.freq - hit.row.decode.freq).abs() < 32.)
                        || !Trial::Quadratic.supported(corrected, &hit, native, deadline)
                    {
                        return Ok(());
                    }
                    hit.row.provenance = StreamDecodeProvenance::Experiment;
                    emit(&hit.row)
                })
            })?;
        }
    }
    Ok(())
}
