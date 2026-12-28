//! Hybrid stage adapters. Reference the unmodified private
//! kernels directly under this module so their pub(super) ports are visible.
//! Ordering, AP decisions and numerical inputs are checked against ft4::receive.
mod routes;
use crate::decode::{experiment::ft4::pool::Input, ft4::Wsjtx, jtdx4::Jtdx};
use crate::decode::{
    experiment::ft4::{
        pool::{AudioView, Detector, Origin, Outcome, Point, Pool, SoftFrame},
        SYNC as COSTAS, WHITE,
    },
    ft4::{subtract::subtract, Hit, Native},
};
use crate::stream::session::{
    StreamDecodeProvenance as Source, StreamDecodedWithProvenance as Row,
};
use crate::{StreamDecodeConfig as Config, StreamDecodedMessage};
use rustfft::{num_complex::Complex32 as C, FftPlanner};
use std::collections::HashSet;

const GRAY: [usize; 4] = [0, 1, 3, 2];
const RVEC: [u8; 77] = {
    let mut bits = [0; 77];
    let mut i = 0;
    while i < bits.len() {
        bits[i] = WHITE[i] - b'0';
        i += 1;
    }
    bits
};

#[allow(clippy::duplicate_mod)]
#[path = "../../lib_wsjtx/ft4/ap.rs"]
mod ap;
#[allow(clippy::duplicate_mod)]
#[path = "../../lib_wsjtx/ft4/spectrum.rs"]
mod spectrum;
#[allow(clippy::duplicate_mod)]
#[path = "../../lib_wsjtx/ft4/sync.rs"]
mod sync;

mod radio;
mod solver;
use radio::{Channel, RefinedPeak, SpectrumView};
use solver::{Attempts, Solver};
#[cfg(test)]
mod parity;

/// Slot lifetime. All mutable decoder state stays with the caller.
#[derive(Default)]
pub(super) struct Engine {
    pub pool: Pool,
    solver: Solver,
}

#[derive(Default)]
struct History {
    seen: HashSet<String>,
    reports: usize,
    sum_dt: f32,
}

enum Step {
    Retry,
    End(Outcome),
    Stop,
}

// Keep the actual AP mask available to display admission, even on a
// retry or JTDX observation whose public provenance has no mask field.
pub(super) struct Observation {
    pub hit: Hit,
    pub ap: usize,
}

struct Owner<'a, D, F> {
    decoder: &'a mut D,
    cfg: &'a Config,
    priors: ap::Priors,
    history: History,
    audio: Vec<f32>,
    emit: F,
}

impl<D: Native, F: FnMut(Observation) -> Result<(), String>> Owner<'_, D, F> {
    // Only this lane can unpack, subtract, apply native display rules and
    // finish. A duplicate can still require subtraction. One codeword may
    // produce several display strings but only one DT observation.
    fn commit(
        &mut self,
        found: solver::FecResult,
        planner: &mut FftPlanner<f32>,
    ) -> Result<Step, String> {
        let solver::FecResult { peak, code, ap } = found;
        let payload = std::array::from_fn(|i| RVEC[i] ^ code[i]);
        let Some(text) = self.decoder.unpack(&payload, self.cfg) else {
            return Ok(if D::JTDX {
                Step::Retry
            } else {
                Step::End(Outcome::Rejected)
            });
        };
        let time = peak.seconds();
        if self.cfg.ndepth != 1 {
            subtract(&mut self.audio, &code, peak.hz, time, planner);
        }
        if !self.history.seen.insert(text.clone()) {
            return Ok(Step::End(Outcome::Rejected));
        }
        let snr = peak.snr();
        let Some(rows) = self.decoder.display(text, &payload, ap, snr, self.cfg) else {
            return Ok(Step::Stop);
        };
        if rows.is_empty() {
            return Ok(Step::Retry);
        }
        let dt = time - 0.5;
        self.history.reports += 1;
        self.history.sum_dt += dt;
        let provenance = if D::JTDX {
            Source::Unknown
        } else {
            Source::from_wsjtx_pass(ap)
        };
        for msg in rows {
            let decode = StreamDecodedMessage {
                msg,
                freq: peak.hz.into(),
                dt: dt.into(),
                sync: peak.sync.into(),
                snr: snr.round().into(),
                itone: [0; 79],
            };
            (self.emit)(Observation {
                ap,
                hit: Hit {
                    row: Row { decode, provenance },
                    code,
                },
            })?;
        }
        Ok(Step::End(Outcome::Hit))
    }

    fn candidate(
        &mut self,
        engine: &mut Engine,
        band: &mut SpectrumView,
        point: Point,
        planner: &mut FftPlanner<f32>,
    ) -> Result<Step, String> {
        let cfg = self.cfg;
        if D::JTDX && cfg.filter && !(cfg.nfa..=cfg.nfb).contains(&(point.hz.round() as f64)) {
            return Ok(Step::End(Outcome::Unknown));
        }
        let mut channel = Channel::acquire::<D>(band, point, planner);
        let mut outcome = Outcome::Miss;
        for range in self.decoder.ranges(cfg.swl) {
            let Some(peak) = channel.align(range) else {
                continue;
            };
            let iq = band.fine::<D>(peak, planner);
            let Some(soft) = iq.demod::<D>(planner) else {
                continue;
            };
            let mut attempts = Attempts::new::<D>(peak, &soft, &self.priors, cfg);
            while let Some(trial) = attempts.next(&self.priors) {
                let Some(found) = engine.solver.solve::<D>(trial) else {
                    continue;
                };
                outcome = Outcome::Rejected;
                match self.commit(found, planner)? {
                    Step::Retry => (),
                    end => return Ok(end),
                }
            }
        }
        Ok(Step::End(outcome))
    }

    fn run(
        &mut self,
        engine: &mut Engine,
        origin: Origin,
        planner: &mut FftPlanner<f32>,
    ) -> Result<(), String> {
        let limit = if self.cfg.ndepth == 1 { 1 } else { 3 };
        for round in 0..limit {
            let before = self.history.seen.len();
            // Freeze the scan and long FFT together. Subtraction changes
            // only the next round's input, never an in-flight candidate.
            let coords = spectrum::candidates::<D>(&self.audio, self.cfg, planner);
            let id = engine.pool.publish(Origin { round, ..origin }, coords);
            debug_assert_eq!(engine.pool.scan(id).origin, Origin { round, ..origin });
            let mut band = SpectrumView::new(&self.audio, planner);
            for rank in 0..engine.pool.scan(id).points.len() {
                let point = engine.pool.scan(id).points[rank];
                match self.candidate(engine, &mut band, point, planner)? {
                    Step::End(outcome) => engine.pool.record(point, outcome),
                    Step::Stop => {
                        engine.pool.record(point, Outcome::Rejected);
                        return Ok(());
                    }
                    Step::Retry => unreachable!("only the pass scheduler consumes a retry"),
                }
            }
            if self.history.seen.len() == before {
                break;
            }
        }
        Ok(())
    }
}

impl Engine {
    pub(super) fn drive<D: Native>(
        &mut self,
        decoder: &mut D,
        cfg: &Config,
        view: AudioView<'_>,
        emit: impl FnMut(Observation) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut audio = vec![0.; D::N];
        for (dst, src) in audio.iter_mut().zip(view.pcm) {
            if src.is_finite() {
                *dst = *src;
            }
        }
        if audio.iter().all(|x| *x == 0.) {
            return Ok(());
        }
        let mut planner = FftPlanner::new();
        decoder.prepare(&mut audio, cfg, &mut planner);
        let detector = match (D::JTDX, cfg.nagcc) {
            (false, _) => Detector::Wsjtx,
            (true, false) => Detector::Jtdx,
            (true, true) => Detector::Agc,
        };
        let origin = Origin {
            detector,
            input: view.input,
            round: 0,
        };
        let mut owner = Owner {
            decoder,
            cfg,
            audio,
            priors: ap::Priors::new::<D>(cfg),
            history: History::default(),
            emit,
        };
        owner.run(self, origin, &mut planner)?;
        owner
            .decoder
            .finish(owner.history.reports, owner.history.sum_dt);
        Ok(())
    }
}
