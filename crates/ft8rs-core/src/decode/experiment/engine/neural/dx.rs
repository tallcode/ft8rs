//! Per-lane v5 measurements for one target slot. The borrowed mailbox cannot
//! enter either lane's persistent recipe, history, or checkpoint.
use super::{lanes::Frame, mux::Source};
use crate::decode::experiment::pursuit::{Input, Tap};
use std::time::Instant;

const DIRECT: usize = 384;
const RESIDUAL: usize = 192;
const BATCH: usize = 16;

pub(super) struct Capture<'a> {
    tap: &'a Tap,
    source: Source,
    low: f64,
    high: f64,
    deadline: Instant,
    remaining: [usize; 2],
}

impl<'a> Capture<'a> {
    pub(super) fn new(source: Source, frame: Frame<'a>) -> Option<Self> {
        Some(Self {
            tap: frame.dx?,
            source,
            low: frame.config.nfa,
            high: frame.config.nfb,
            deadline: frame.deadline,
            remaining: [DIRECT, RESIDUAL],
        })
    }

    fn valid(&self, f: f64, dt: f64) -> bool {
        (self.low..=self.high).contains(&f)
            && (0.0..=5950.0).contains(&f)
            && (-15.0..=15.0).contains(&dt)
    }

    fn send(&self, priority: bool, sic: usize, f: f64, dt: f64, row: &[f32; 174]) -> bool {
        let name = match self.source {
            Source::Gate => "gate",
            Source::Reference => "reference",
        };
        self.tap
            .tx
            .send(Input::Soft(name, priority, sic, f, dt, Box::new(*row)))
            .is_ok()
    }

    // Called once, before the first ordinary demodulation. A failure in
    // this optional batch must leave the ordinary receiver operational.
    pub(super) fn priority(
        &self,
        sic: usize,
        mut infer: impl FnMut(&[(f64, f64)]) -> Result<Vec<f32>, String>,
    ) {
        if sic != 0 || Instant::now() >= self.deadline {
            return;
        }
        let mut points = Vec::with_capacity(self.tap.points.len());
        for &(mut f, mut dt) in self.tap.points.iter() {
            if !self.valid(f, dt) {
                continue;
            }
            // Preserve the exact coordinates used by each front end.
            if self.source == Source::Gate {
                f = f as f32 as f64;
                dt = dt as f32 as f64;
            }
            if self.valid(f, dt) && !points.contains(&(f, dt)) {
                points.push((f, dt));
            }
        }
        for batch in points.chunks(BATCH) {
            if Instant::now() >= self.deadline {
                break;
            }
            let Ok(y) = infer(batch) else { break };
            if y.len() != batch.len() * 174 || !y.iter().all(|v| v.is_finite()) {
                break;
            }
            for (&(f, dt), row) in batch.iter().zip(y.as_chunks::<174>().0) {
                if !self.send(true, 0, f, dt, row) {
                    return;
                }
            }
        }
    }

    pub(super) fn ordinary<'b>(
        &mut self,
        sic: usize,
        rows: impl Iterator<Item = (f64, f64, &'b [f32])>,
    ) {
        let budget = usize::from(sic != 0);
        if self.remaining[budget] == 0 || Instant::now() >= self.deadline {
            return;
        }
        for (f, dt, soft) in rows {
            let Ok(row) = <&[f32; 174]>::try_from(soft) else {
                continue;
            };
            if !self.valid(f, dt) || !row.iter().all(|v| v.is_finite()) {
                continue;
            }
            if !self.send(false, sic, f, dt, row) {
                self.remaining = [0, 0];
                return;
            }
            self.remaining[budget] -= 1;
            if self.remaining[budget] == 0 {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread, time::Duration};

    fn tap(points: Vec<(f64, f64)>) -> (Tap, mpsc::Receiver<Input>) {
        let (tx, rx) = mpsc::channel();
        (
            Tap {
                points: points.into(),
                tx,
            },
            rx,
        )
    }

    fn lane(tap: &Tap, source: Source) -> Capture<'_> {
        Capture {
            tap,
            source,
            low: 200.,
            high: 3000.,
            deadline: Instant::now() + Duration::from_secs(60),
            remaining: [DIRECT, RESIDUAL],
        }
    }

    #[test]
    fn concurrent_slots_keep_coordinates_and_soft_rows_private() {
        let (a, left) = tap(vec![(400.123456789, 0.123456789)]);
        let (b, right) = tap(vec![(700.123456789, -0.123456789)]);
        thread::scope(|scope| {
            for t in [&a, &b] {
                scope.spawn(move || {
                    for source in [Source::Gate, Source::Reference] {
                        lane(t, source).priority(0, |p| Ok(vec![p[0].0 as f32; 174]));
                    }
                });
            }
        });
        for (tap, rx) in [(a, left), (b, right)] {
            let (f, dt) = tap.points[0];
            drop(tap);
            for expected in ["gate", "reference"] {
                let Input::Soft(name, true, 0, actual, offset, row) = rx.try_recv().unwrap() else {
                    panic!("unexpected non-priority observation");
                };
                assert_eq!(name, expected);
                let coords = if name == "gate" {
                    (f as f32 as f64, dt as f32 as f64)
                } else {
                    (f, dt)
                };
                assert_eq!((actual, offset), coords);
                assert_eq!(*row, [f as f32; 174]);
            }
            assert!(matches!(
                rx.try_recv(),
                Err(mpsc::TryRecvError::Disconnected)
            ));
        }
    }

    #[test]
    fn optional_priority_failure_never_fabricates_soft_values() {
        let (t, rx) = tap(vec![(500., 0.), (500., 0.), (10., 0.), (300., f64::NAN)]);
        let mut capture = lane(&t, Source::Gate);
        capture.priority(1, |_| panic!("priority on residual"));
        for values in [
            Ok(vec![1.; 173]),
            Ok(vec![f32::NAN; 174]),
            Err("failed".into()),
        ] {
            capture.priority(0, |p| {
                assert_eq!(p, &[(500., 0.)]);
                values.clone()
            });
        }
        assert!(rx.try_recv().is_err());
        let y = [2.; 174];
        for sic in [0, 1, 2] {
            let bad = [(500., 0., &y[..173]), (10., 0., &y[..])];
            let good = (0..500).map(|i| (500. + i as f64, 0., &y[..]));
            capture.ordinary(sic, bad.into_iter().chain(good));
        }
        let rows: Vec<_> = rx
            .try_iter()
            .map(|input| {
                let Input::Soft("gate", false, sic, f, _, row) = input else {
                    panic!()
                };
                assert_eq!(*row, y);
                (sic, f)
            })
            .collect();
        assert_eq!(rows.len(), DIRECT + RESIDUAL);
        assert_eq!(rows[DIRECT - 1], (0, 883.));
        assert_eq!(rows[DIRECT], (1, 500.));
        assert_eq!(rows.last(), Some(&(1, 691.)));
    }
}
