//! Slot-local mixed subscriptions. The native loop and specialist have
//! already completed delivery. Only a waveform-checked terminal can leave.
use super::super::Slot;
use super::*;
use crate::decode::experiment::ft4::{compensate_drift, mix};
use std::time::{Duration, Instant};

type Word = [u8; 174];
type Sink<'a> = &'a mut dyn FnMut(&Row, f32) -> Result<(), String>;
struct Routes<'a> {
    cfg: &'a Config,
    raw: &'a [f32],
    limit: Instant,
    seen: HashSet<String>,
    emit: Sink<'a>,
    solver: Solver,
    occupied: Vec<f32>,
}
impl Routes<'_> {
    fn expired(&self) -> bool {
        Instant::now() >= self.limit
    }
    fn check(
        &mut self,
        view: AudioView<'_>,
        alignment: mix::Alignment,
        w: &Word,
    ) -> Result<bool, String> {
        let Some(msg) = mix::message(w) else {
            return Ok(false);
        };
        if self.seen.contains(&msg) || self.expired() {
            return Ok(false);
        }
        let Some(decode) = mix::verify(view.pcm, alignment, w, msg.clone(), Some(self.limit))
        else {
            return Ok(false);
        };
        if self.expired() || !(self.cfg.nfa..=self.cfg.nfb).contains(&decode.freq) {
            return Ok(false);
        }
        // A residual may propose a word but cannot verify itself.
        if view.input == Input::Residual
            && mix::verify(self.raw, alignment, w, msg.clone(), Some(self.limit)).is_none()
        {
            return Ok(false);
        }
        let row = Row {
            decode,
            provenance: Source::Experiment,
        };

        self.seen.insert(msg);
        let hz = alignment.hz;
        self.occupied.push(hz);
        (self.emit)(&row, hz)?;
        Ok(true)
    }
    fn try_word(
        &mut self,
        solver_j: bool,
        peak: RefinedPeak,
        x: [f32; 174],
        mask: [i8; 174],
    ) -> Option<Word> {
        if self.expired() {
            return None;
        }
        let r = solver::Request::mixed(peak, x, mask, self.cfg);
        let f = if solver_j {
            self.solver.solve::<Jtdx>(r)
        } else {
            self.solver.solve::<Wsjtx>(r)
        }?;
        Some(f.code)
    }
    // The coherent lock, not native coarse sync, supplies the final coordinates.
    fn reader(
        &mut self,
        view: AudioView<'_>,
        peak: RefinedPeak,
        c: &mix::Lock,
        iq: &radio::IQFrame<RefinedPeak>,
        fft: &mut FftPlanner<f32>,
    ) -> Result<bool, String> {
        let Some(metrics) = iq.demod::<Wsjtx>(fft) else {
            return Ok(false);
        };
        for j in [true, false] {
            for x in metrics {
                if let Some(w) = self.try_word(j, peak, x.values, [0; 174]) {
                    if self.check(view, c.alignment(), &w)? {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
    fn soft(
        &mut self,
        view: AudioView<'_>,
        peak: RefinedPeak,
        c: &mix::Lock,
        soft: [f32; 174],
    ) -> Result<bool, String> {
        for (x, mask) in mix::fields(self.cfg, soft) {
            for j in [true, false] {
                if self.expired() {
                    return Ok(false);
                }
                if let Some(w) = self.try_word(j, peak, x, mask) {
                    if self.check(view, c.alignment(), &w)? {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
    fn aligned(&mut self, view: AudioView<'_>, pool: &Pool) -> Result<(), String> {
        let mut fft = FftPlanner::new();
        let residual = view.input == Input::Residual;
        let original = view.input == Input::Slot;
        let cached = original || residual;
        let scans = || {
            pool.scans()
                .iter()
                .filter(|s| s.origin.input == view.input && s.origin.round == 0)
        };
        let fresh;
        let mut local = Pool::default();
        let (fits, scan) = if cached {
            let Some(s) = scans().find(|s| s.origin.detector == Detector::Coherent) else {
                return Ok(());
            };
            (mix::cached(pool, view.input), s)
        } else {
            fresh = mix::peaks(view.pcm, self.cfg);
            let i = local.publish(
                Origin {
                    detector: Detector::Coherent,
                    input: view.input,
                    round: 0,
                },
                fresh.iter().map(|p| p.coord()),
            );
            (fresh.as_slice(), local.scan(i))
        };
        let mut band = None;
        let mut padded = Vec::new();
        let n = if residual { Wsjtx::N } else { Jtdx::N };
        'point: for (fit, &p) in fits
            .iter()
            .zip(&scan.points)
            .take(if cached { 32 } else { 10 })
        {
            if self.expired() || p.score < if cached { 12. } else { 15. } {
                break;
            }
            if fit.coord() != (p.hz, p.score)
                || self.occupied.iter().any(|f| (*f - p.hz).abs() < 5.)
            {
                continue;
            }
            let Some(c) = fit.align(view.pcm) else {
                continue;
            };
            if cached && c.q < 3.2 {
                continue;
            }
            let peak = RefinedPeak {
                parent: p,
                hz: c.hz(),
                start: (c.t + 9) / 18,
                sync: c.q,
            };
            if original {
                // Reuse the raw coherent scan. A fading waveform can need
                // the transition reader without a native front-end retry.
                if let Some(x) = c.edge(view.pcm, self.limit) {
                    self.soft(view, peak, &c, x)?;
                }
                continue;
            }
            let b = band.get_or_insert_with(|| {
                padded.extend_from_slice(&view.pcm[..n.min(view.pcm.len())]);
                padded.resize(n, 0.);
                SpectrumView::new(&padded, &mut fft)
            });
            if residual {
                // A single W extraction on cancellation audio. Require raw verification.
                let iq = b.fine::<Wsjtx>(peak, &mut fft);
                self.reader(view, peak, &c, &iq, &mut fft)?;
                continue;
            }
            let iq = b.fine::<Jtdx>(peak, &mut fft);
            if self.reader(view, peak, &c, &iq, &mut fft)? {
                continue;
            }
            // Reuse the two projections already made for the timing decision.
            for values in c.direct() {
                if self.soft(view, peak, &c, values)? {
                    continue 'point;
                }
            }
            if let Some(x) = c.edge(view.pcm, self.limit) {
                if self.soft(view, peak, &c, x)? {
                    continue;
                }
            }
            // Only a nearby native observation pays for the expensive deep fallback.
            if scans().any(|scan| {
                scan.origin.detector != Detector::Coherent
                    && scan.points.iter().any(|q| (q.hz - p.hz).abs() < 16.)
            }) {
                if let Some(d) = fit.deep(view, p, self.cfg, Some(self.limit)) {
                    for legacy in [false, true] {
                        if let Some(w) = mix::spelling(&d.msg, legacy) {
                            if self.check(
                                view,
                                mix::Alignment {
                                    t: ((d.dt + 0.5) * 12000.).round() as i32,
                                    hz: d.freq as f32,
                                    sigma: c.sigma(),
                                    q: d.sync as f32,
                                },
                                &w,
                            )? {
                                break;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
enum Event {
    Hit(Box<Row>, f32),
    End,
}

struct Output<'a> {
    seen: HashSet<String>,
    occupied: Vec<f32>,
    emit: &'a mut dyn FnMut(&Row) -> Result<(), String>,
}
impl Output<'_> {
    fn publish(&mut self, row: &Row, hz: f32) -> Result<(), String> {
        if self.seen.contains(&row.decode.msg) || self.occupied.iter().any(|f| (*f - hz).abs() < 5.)
        {
            return Ok(());
        }
        (self.emit)(row)?;
        self.seen.insert(row.decode.msg.clone());
        self.occupied.push(hz);
        Ok(())
    }
    fn offer(&mut self, decode: StreamDecodedMessage) -> Result<(), String> {
        let hz = decode.freq as f32;
        self.publish(
            &Row {
                decode,
                provenance: Source::Experiment,
            },
            hz,
        )
    }

    fn revisit(
        &mut self,
        cfg: &Config,
        pcm: &[f32],
        view: AudioView<'_>,
        pool: &Pool,
        limit: Instant,
    ) -> Result<(), String> {
        Routes {
            cfg,
            raw: pcm,
            limit,
            seen: self.seen.clone(),
            occupied: self.occupied.clone(),
            solver: Solver::default(),
            emit: &mut |row, hz| self.publish(row, hz),
        }
        .aligned(view, pool)
    }
    fn curved(
        &mut self,
        cfg: &Config,
        pcm: &[f32],
        pool: &Pool,
        limit: Instant,
    ) -> Result<(), String> {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        };
        let mut views = vec![];
        compensate_drift(pcm, true, Some(limit), |x| {
            views.push(x.to_vec());
            Ok(())
        })?;
        let next = AtomicUsize::new(0);
        let (senders, receivers): (Vec<_>, Vec<_>) =
            (0..views.len()).map(|_| mpsc::channel::<Event>()).unzip();
        let known = &self.seen.clone();
        let occupied = &self.occupied.clone();
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4)
            .min(views.len());
        std::thread::scope(|scope| {
            let mut started = 0;
            for _ in 0..workers {
                if workers == 1 {
                    break;
                }
                let senders = senders.clone();
                let next = &next;
                let views = &views;
                let worker = std::thread::Builder::new().spawn_scoped(scope, move || loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(pcm_view) = views.get(i) else { break };
                    let tx = &senders[i];
                    let mut send = |row: &Row, hz| {
                        tx.send(Event::Hit(Box::new(row.clone()), hz))
                            .map_err(|_| String::from("consumer stopped"))
                    };
                    let mut r = Routes {
                        cfg,
                        raw: pcm,
                        limit,
                        seen: known.clone(),
                        occupied: occupied.clone(),
                        emit: &mut send,
                        solver: Solver::default(),
                    };
                    if !r.expired()
                        && r.aligned(
                            AudioView {
                                input: Input::Quadratic(i),
                                pcm: pcm_view,
                            },
                            pool,
                        )
                        .is_err()
                    {
                        break;
                    }
                    if tx.send(Event::End).is_err() {
                        break;
                    }
                });
                if worker.is_err() {
                    break;
                }
                started += 1;
            }
            drop(senders);
            if started == 0 {
                // The same pre-pass snapshot is used even on a single worker.
                for (i, samples) in views.iter().enumerate() {
                    if Instant::now() >= limit {
                        break;
                    }
                    Routes {
                        cfg,
                        raw: pcm,
                        limit,
                        seen: known.clone(),
                        occupied: occupied.clone(),
                        solver: Solver::default(),
                        emit: &mut |row, hz| self.publish(row, hz),
                    }
                    .aligned(
                        AudioView {
                            input: Input::Quadratic(i),
                            pcm: samples,
                        },
                        pool,
                    )?;
                }
                return Ok(());
            }
            // Per-view queues let the caller flush the ready prefix immediately.
            for rx in receivers {
                while let Event::Hit(row, hz) = rx.recv().map_err(|e| e.to_string())? {
                    self.publish(&row, hz)?;
                }
            }
            Ok(())
        })
    }
}
impl Engine {
    pub(in super::super) fn mix(
        &self,
        slot: Slot<'_>,
        residual: Option<&[f32]>,
        start: Instant,
        seen: HashSet<String>,
        occupied: Vec<f32>,
        mut emit: impl FnMut(&Row) -> Result<(), String>,
    ) -> Result<(), String> {
        let Slot { cfg, pcm, deadline } = slot;
        // A caller can supply a longer buffer. Never score this slot's
        // hypotheses against samples from the next one.
        let pcm = &pcm[..pcm.len().min(cfg.mode.samples_12k())];
        if pcm.iter().any(|x| !x.is_finite()) || pcm.iter().all(|x| *x == 0.) {
            return Ok(());
        }
        let begin = Instant::now();
        let cutoff = deadline
            .map_or(begin + Duration::from_millis(1050), |d| {
                d.min(start + Duration::from_millis(2850))
            })
            .min(begin + Duration::from_millis(1050));
        let mut out = Output {
            seen,
            occupied,
            emit: &mut emit,
        };
        let curve_limit = cutoff.min(begin + Duration::from_millis(450));
        if begin < curve_limit {
            out.curved(cfg, pcm, &self.pool, curve_limit)?;
        }
        let limit = cutoff.min(Instant::now() + Duration::from_millis(155));
        if let Some(audio) = residual.filter(|_| Instant::now() < limit) {
            out.revisit(
                cfg,
                pcm,
                AudioView {
                    input: Input::Residual,
                    pcm: audio,
                },
                &self.pool,
                limit,
            )?;
        }
        let limit = cutoff.min(Instant::now() + Duration::from_millis(85));
        if Instant::now() < limit {
            out.revisit(
                cfg,
                pcm,
                AudioView {
                    input: Input::Slot,
                    pcm,
                },
                &self.pool,
                limit,
            )?;
        }
        let weak_end = cutoff.min(Instant::now() + Duration::from_millis(185));
        if Instant::now() < weak_end && cfg.lft8apon && cfg.ncontest < 6 {
            let mut pending = mix::Pending::default();
            let occupied = out.occupied.clone();
            mix::steady(
                &mut pending,
                pcm,
                mix::cached(&self.pool, Input::Slot),
                &occupied,
                cfg,
                weak_end,
                |decode| out.offer(decode),
            )?;
            // A faster prefix must not take time away from the retry list.
            let extra_end = (Instant::now() + Duration::from_millis(100))
                .min(cutoff)
                .min(start + Duration::from_millis(2850));
            pending.finish(cfg, &out.occupied.clone(), extra_end, |decode| {
                out.offer(decode)
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(msg: &str) -> Row {
        Row {
            decode: StreamDecodedMessage {
                msg: msg.into(),
                dt: 0.,
                freq: 1400.,
                snr: -20.,
                sync: 4.,
                itone: [0; 79],
            },
            provenance: Source::Experiment,
        }
    }
    #[test]
    fn terminal_state_is_not_committed_on_sink_failure() {
        let mut fail = |_: &Row| Err("closed".to_owned());
        let mut out = Output {
            seen: HashSet::from(["old".to_owned()]),
            occupied: vec![810.],
            emit: &mut fail,
        };
        out.publish(&row("old"), 1200.).unwrap();
        out.publish(&row("near"), 811.).unwrap();
        assert_eq!(out.publish(&row("new"), 1400.).unwrap_err(), "closed");
        assert_eq!(out.seen.len(), 1);
        assert_eq!(out.occupied, [810.]);
    }
    #[test]
    fn same_observation_is_not_a_second_hit() {
        let mut calls = vec![];
        let mut sink = |v: &Row| {
            calls.push(v.decode.msg.clone());
            Ok(())
        };
        let mut out = Output {
            seen: HashSet::new(),
            occupied: vec![],
            emit: &mut sink,
        };
        for (msg, hz) in [("a", 1000.), ("a", 1400.), ("b", 1004.), ("c", 1400.)] {
            out.publish(&row(msg), hz).unwrap();
        }
        assert_eq!(calls, ["a", "c"]);
    }
}
