//! One detector ranking per audio view. Prepare work in rank order and
//! commit only the ready prefix on the caller, including on callback failure.
use super::super::{
    pool::{Detector, Input, Origin, Outcome, Pool},
    standard_message,
};
use super::{
    carriers,
    flow::{AudioView, PeakObservation, SearchInput},
    search, spectrum, HashCallBook, Instant, StreamDecodeConfig, StreamDecodedMessage, END, FS,
    SYMBOL,
};

const WIDTH: f32 = 4. * FS / SYMBOL as f32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Primary,
    Nearby,
    Deep,
}

impl Stage {
    fn select<'a, 'p>(
        self,
        pool: &'p [PeakObservation<'a>],
        occupied: &[f32],
        done: &[f32],
    ) -> Vec<&'p PeakObservation<'a>> {
        let limit = match self {
            Self::Primary => 48,
            Self::Nearby => 24,
            Self::Deep => 96,
        };
        pool.iter()
            .filter(|p| {
                let c = p.carrier();
                let clear = occupied.iter().all(|&f| (f - c.freq).abs() > WIDTH);
                match (self, p.view().input) {
                    (Self::Primary, Input::Slot) => c.primary && clear,
                    (Self::Nearby, Input::Residual) => {
                        c.primary && !clear && occupied.iter().all(|&f| (f - c.freq).abs() > 10.)
                    }
                    (Self::Deep, Input::Slot) => clear,
                    _ => false,
                }
            })
            // The deep quota counts already covered ranks as well.
            .take(limit)
            .filter(|p| {
                self != Self::Deep || done.iter().all(|&f| (f - p.carrier().freq).abs() >= WIDTH)
            })
            .collect()
    }

    fn admits(self, freq: f32, msg: &str, done: &[f32]) -> bool {
        let separated = match self {
            Self::Primary => !done.iter().any(|&f| (f - freq).abs() < WIDTH),
            Self::Nearby => !done.iter().any(|&f| (f - freq).abs() < 10.),
            Self::Deep => done.iter().all(|&f| (freq - f).abs() >= WIDTH),
        };
        separated && (self == Self::Primary || standard_message(msg))
    }
}

fn scan<'a>(
    directory: &mut Pool,
    view: AudioView<'a>,
    cfg: &StreamDecodeConfig,
) -> Vec<PeakObservation<'a>> {
    let fits = carriers(&spectrum(view.pcm), cfg);
    let id = directory.publish(
        Origin {
            detector: Detector::Coherent,
            input: view.input,
            round: 0,
        },
        fits.iter().map(|c| (c.freq, c.score)),
    );
    directory.coherent.push((
        view.input,
        fits.iter().copied().map(super::mix::Fit).collect(),
    ));
    directory
        .scan(id)
        .points
        .iter()
        .copied()
        .map(|p| PeakObservation::new(p, view, fits[p.rank]))
        .collect()
}

pub(crate) fn recover(
    directory: &mut Pool,
    cfg: &StreamDecodeConfig,
    book: &HashCallBook,
    input: SearchInput<'_>,
    mut emit: impl FnMut(StreamDecodedMessage, (u8, u8)) -> Result<(), String>,
) -> Result<(), String> {
    let audio = &input.original[..input.original.len().min(cfg.mode.samples_12k())];
    if audio.len() < END || audio.iter().any(|x| !x.is_finite()) || audio.iter().all(|&x| x == 0.) {
        return Ok(());
    }
    let original = scan(
        directory,
        AudioView {
            input: Input::Slot,
            pcm: audio,
        },
        cfg,
    );
    let mut done = Vec::new();
    for stage in [Stage::Primary, Stage::Nearby, Stage::Deep] {
        if input.deadline.is_some_and(|t| Instant::now() >= t) {
            break;
        }
        let nearby;
        let pool = if stage == Stage::Nearby {
            let Some(residual) = input.residual.filter(|r| r.len() >= END) else {
                continue;
            };
            nearby = scan(
                directory,
                AudioView {
                    input: Input::Residual,
                    pcm: residual,
                },
                cfg,
            );
            &nearby
        } else {
            &original
        };
        let jobs = stage.select(pool, input.occupied, &done);
        ordered_search(&jobs, cfg, book, &input, stage, |job, row| {
            let c = job.carrier();
            if row.is_some() {
                directory.record(job.point, Outcome::Hit);
            }
            if let Some(row) = row.filter(|r| stage.admits(c.freq, &r.decode.msg, &done)) {
                done.push(c.freq);
                emit(row.decode, row.kind)?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn ordered_search(
    work: &[&PeakObservation<'_>],
    cfg: &StreamDecodeConfig,
    book: &HashCallBook,
    input: &SearchInput<'_>,
    stage: Stage,
    mut accept: impl FnMut(&PeakObservation<'_>, Option<super::Recovery>) -> Result<(), String>,
) -> Result<(), String> {
    let deep = stage == Stage::Deep;
    let deadline = input.deadline;
    let linear = input.linear;
    use std::{
        collections::BTreeMap,
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        thread,
    };
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4)
        .min(work.len());
    let expired = || deadline.is_some_and(|t| Instant::now() >= t);
    if work.is_empty() || expired() {
        return Ok(());
    }
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        let mut started = false;
        for _ in 0..workers {
            if workers == 1 {
                break;
            }
            let tx = tx.clone();
            let next = &next;
            let private = book.clone_book();
            let worker = thread::Builder::new().spawn_scoped(scope, move || {
                while !expired() {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&c) = work.get(i) else {
                        break;
                    };
                    let row = search(c, cfg, &private, deadline, deep, linear);
                    if tx.send((i, row)).is_err() {
                        break;
                    }
                }
            });
            if worker.is_err() {
                break;
            }
            started = true;
        }
        drop(tx);
        if !started {
            let private = book.clone_book();
            for &c in work {
                if expired() {
                    break;
                }
                accept(c, search(c, cfg, &private, deadline, deep, linear))?;
            }
            return Ok(());
        }
        let mut pending = BTreeMap::new();
        let mut cursor = 0;
        // Stream the available prefix immediately without joining workers.
        for (index, row) in rx {
            pending.insert(index, row);
            while let Some(result) = pending.remove(&cursor) {
                if let Err(err) = accept(work[cursor], result) {
                    next.store(work.len(), Ordering::Relaxed);
                    return Err(err);
                }
                cursor += 1;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::Carrier;
    fn mock(view: AudioView<'_>, c: Carrier) -> PeakObservation<'_> {
        let p = super::super::super::pool::Point {
            scan: 0,
            rank: 0,
            hz: c.freq,
            score: c.score,
        };
        PeakObservation::new(p, view, c)
    }
    fn carrier(freq: f32) -> Carrier {
        Carrier {
            freq,
            score: 10.,
            primary: true,
            phase: 0.,
            offset: 0.,
            sigma: 1.,
        }
    }

    #[test]
    fn rank_cut_precedes_duplicate_skip() {
        let pool: Vec<_> = (0..100)
            .map(|i| {
                mock(
                    AudioView {
                        input: Input::Slot,
                        pcm: &[],
                    },
                    carrier(300. + i as f32 * 10.),
                )
            })
            .collect();
        let primary = Stage::Primary.select(&pool, &[], &[]);
        assert_eq!(primary.len(), 48);
        let deep = Stage::Deep.select(&pool, &[], &[300.]);
        assert_eq!(deep.len(), 87);
        assert!(std::ptr::eq(deep[0], primary[9]));
        assert!(std::ptr::eq(*deep.last().unwrap(), &pool[95]));
        assert!(Stage::Nearby.select(&pool, &[280.], &[]).is_empty());
    }

    #[test]
    fn projections_belong_to_one_observation_only() {
        let raw = [0.5; 1152];
        let residual = [0.; 1152];
        let c = carrier(1000.);
        let pool = [
            mock(
                AudioView {
                    input: Input::Slot,
                    pcm: &raw,
                },
                c,
            ),
            mock(
                AudioView {
                    input: Input::Residual,
                    pcm: &residual,
                },
                c,
            ),
        ];
        let first = Stage::Primary.select(&pool, &[], &[])[0];
        let deep = Stage::Deep.select(&pool, &[], &[])[0];
        let nearby = Stage::Nearby.select(&pool, &[1020.], &[])[0];
        assert!(std::ptr::eq(first.projections(), deep.projections()));
        assert_ne!(first.projections(), nearby.projections());
        assert_eq!(nearby.projections().0, [[0.; 4]; 2]);
        assert!(Stage::Nearby.select(&pool, &[1010.], &[]).is_empty());
        assert_eq!(first.projections(), &super::super::measure(&raw, &c, 0));
    }
}
