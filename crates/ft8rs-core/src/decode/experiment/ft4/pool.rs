//! Slot-local observation directory. Stable identity = (scan, original rank).
//! Positions can travel between receivers. Detector scores never cross scales.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Input {
    Slot,
    Residual,
    Window(usize),
    Linear(usize),
    Quadratic(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Detector {
    Wsjtx,
    Jtdx,
    Agc,
    Coherent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Origin {
    pub detector: Detector,
    pub input: Input,
    pub round: usize,
}

/// Read-only mono 12 kHz PCM. Window(n) starts n samples into the slot.
#[derive(Clone, Copy)]
pub(crate) struct AudioView<'a> {
    pub input: Input,
    pub pcm: &'a [f32],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Point {
    pub scan: usize,
    pub rank: usize,
    pub hz: f32,
    pub score: f32,
}

/// An unvisited or interrupted candidate is never a confirmed miss.
/// Hit describes local acceptance before the slot delivery policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Unknown,
    Miss,
    Rejected,
    Hit,
}

pub(crate) struct Scan {
    pub origin: Origin,
    pub points: Vec<Point>,
    pub outcomes: Vec<Outcome>,
}

#[derive(Default)]
pub(crate) struct Pool {
    scans: Vec<Scan>,
    // Only for the immutable, slot-local original and cancellation views.
    pub(super) coherent: Vec<(Input, Vec<super::mix::Fit>)>,
}

impl Pool {
    // Only detached native scans enter here. Coherent caches stay with the slot.
    pub fn append_native(&mut self, detached: Self) {
        assert!(detached.coherent.is_empty());
        for mut scan in detached.scans {
            for point in &mut scan.points {
                point.scan = self.scans.len();
            }
            self.scans.push(scan);
        }
    }
    pub fn publish(
        &mut self,
        origin: Origin,
        coords: impl IntoIterator<Item = (f32, f32)>,
    ) -> usize {
        let scan = self.scans.len();
        let points: Vec<_> = coords
            .into_iter()
            .enumerate()
            .map(|(rank, (hz, score))| Point {
                scan,
                rank,
                hz,
                score,
            })
            .collect();
        let outcomes = vec![Outcome::Unknown; points.len()];
        self.scans.push(Scan {
            origin,
            points,
            outcomes,
        });
        scan
    }
    pub fn scan(&self, id: usize) -> &Scan {
        &self.scans[id]
    }
    pub fn record(&mut self, point: Point, result: Outcome) {
        let status = &mut self.scans[point.scan].outcomes[point.rank];
        // One coherent observation can be revisited in the deep pass.
        if *status != Outcome::Hit {
            *status = result;
        }
    }
    pub fn scans(&self) -> &[Scan] {
        &self.scans
    }
}

/// Codeword order, bit one positive. Native metrics use f32, coherent
/// likelihoods use f64. Only copies may have an AP mask applied.
#[derive(Clone, Copy)]
pub(crate) struct SoftFrame<T> {
    pub values: [T; 174],
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rebase_detached_scans_without_losing_empty_rounds_or_ranks() {
        let mut slot = Pool::default();
        let base = Origin {
            detector: Detector::Wsjtx,
            input: Input::Slot,
            round: 0,
        };
        slot.publish(base, [(1234., 1.)]);
        for i in 0..2 {
            let mut other = Pool::default();
            let view = Origin {
                input: Input::Quadratic(i),
                ..base
            };
            other.publish(view, []);
            let scan = other.publish(Origin { round: 1, ..view }, [(500., 3.), (500., 2.)]);
            other.record(other.scan(scan).points[1], Outcome::Hit);
            slot.append_native(other);
            let id = 2 + 2 * i;
            assert_eq!(slot.scan(id - 1).origin, view);
            assert!(slot.scan(id - 1).points.is_empty());
            let p = slot.scan(id).points[1];
            assert_eq!((p.scan, p.rank, p.score), (id, 1, 2.));
            slot.record(p, Outcome::Miss);
            assert_eq!(slot.scan(id).outcomes, [Outcome::Unknown, Outcome::Hit]);
        }
        assert_eq!(slot.scan(0).outcomes, [Outcome::Unknown]);
    }
}
