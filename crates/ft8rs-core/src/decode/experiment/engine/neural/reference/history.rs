//! Source: ft8rs 7271a73 decode/experiment/neural/reference/mod.rs via B13 detail.
use super::*;
#[derive(Clone)]
pub(super) struct Weak {
    pub(super) sic_calls: usize,
    pub(super) key: CandidateKey,
    pub(super) p: Peak,
    pub(super) ee: f64,
    pub(super) soft: Vec<f32>,
}
pub(super) struct History {
    pub(super) time: SlotTimestamp,
    pub(super) hits: Vec<Hit>,
    pub(super) failed: Vec<Weak>,
}

impl Frame<'_> {
    pub(super) fn failed(&self) -> Vec<Weak> {
        let mut v: Vec<_> = self
            .fail
            .values()
            .filter(|w| !self.hits.iter().any(|h| h.close(w.p)))
            .cloned()
            .collect();
        v.sort_by(|a, b| {
            a.ee.total_cmp(&b.ee)
                .then(a.p.f.total_cmp(&b.p.f))
                .then(a.p.dt.total_cmp(&b.p.dt))
                .then(a.key.cmp(&b.key))
        });
        v.truncate(256);
        v
    }
}

pub(super) type View<'a> = (Vec<Hit>, Vec<&'a [Weak]>);

#[derive(Clone, Copy)]
pub(super) struct Memory {
    pub(super) read: for<'a> fn(&'a [History], &SlotTimestamp) -> View<'a>,
    pub(super) commit: fn(&mut Vec<History>, History),
}
impl Default for Memory {
    fn default() -> Self {
        Self {
            read: prior,
            commit: record,
        }
    }
}

fn prior<'a>(history: &'a [History], time: &SlotTimestamp) -> View<'a> {
    let mut prior = vec![];
    let mut previous = vec![];
    for age in 1..=6 {
        if let Some(t) = history
            .iter()
            .find(|h| h.time.add_seconds(30 * age) == *time)
        {
            prior.extend(t.hits.iter().cloned());
            if age <= 2 && !t.failed.is_empty() {
                previous.push(t.failed.as_slice());
            }
        }
    }
    (prior, previous)
}

fn record(history: &mut Vec<History>, snapshot: History) {
    history.retain(|h| h.time != snapshot.time);
    if history.len() == 12 {
        history.remove(0);
    }
    history.push(snapshot);
}
