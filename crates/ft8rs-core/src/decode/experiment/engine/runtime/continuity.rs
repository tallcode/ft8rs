//! Session boundaries for live reception and staged replay.
//! Use ft8rs stream/time.rs date-aware slot arithmetic. Keep same-parity
//! observations private to the existing receivers (e.g. neural/gate/memory.rs).
use super::super::{Hybrid, Plan};
use crate::SlotTimestamp;

/// Live streams only admit an adjacent slot. A manifest may also declare a
/// single same-parity transition. Permission expires on the next slot open.
#[derive(Default)]
pub(in crate::decode::experiment::engine::new_hybrid) struct Timeline {
    last: Option<SlotTimestamp>,
    declared: bool,
}

impl Timeline {
    pub(in crate::decode::experiment::engine::new_hybrid) fn declare_continuation(&mut self) {
        self.declared = true;
    }
    pub(in crate::decode::experiment::engine::new_hybrid) fn resets(
        &self,
        utc: &SlotTimestamp,
    ) -> bool {
        self.last.as_ref().is_some_and(|last| {
            last.add_seconds(15) != *utc && !(self.declared && last.add_seconds(30) == *utc)
        })
    }
    pub(in crate::decode::experiment::engine::new_hybrid) fn open(
        &mut self,
        utc: &SlotTimestamp,
    ) -> bool {
        let reset = self.resets(utc);
        self.declared = false;
        self.last = Some(utc.clone());
        reset
    }
}

/// One receive plan per owner. Discard the whole owner on mode or plan changes.
/// A source or dial change starts a new session even if the caller asks for carry.
pub(crate) struct Replay<'a> {
    plan: Plan,
    channel: Option<(&'a str, Option<u64>)>,
    session: Option<Hybrid>,
}

impl<'a> Replay<'a> {
    pub(crate) fn new(plan: Plan) -> Self {
        Self {
            plan,
            channel: None,
            session: None,
        }
    }

    pub(crate) fn select(
        &mut self,
        source: &'a str,
        dial_hz: Option<u64>,
        carry: bool,
    ) -> Result<(&mut Hybrid, bool), &'static str> {
        if carry && self.session.is_none() {
            return Err("slot needs an initial session");
        }
        let channel = (source, dial_hz);
        let reset = !carry || self.channel != Some(channel);
        if reset {
            self.session = Some(Hybrid::new(self.plan));
            self.channel = Some(channel);
        }
        let receiver = self.session.as_mut().expect("open replay session");
        receiver.timeline.declared = !reset;
        Ok((receiver, reset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn utc() -> SlotTimestamp {
        SlotTimestamp::parse("230208_235945").unwrap()
    }
    #[test]
    fn explicit_replay_transition_expires_after_one_slot() {
        let mut t = Timeline::default();
        assert!(!t.open(&utc()));
        t.declare_continuation();
        assert!(!t.open(&utc().add_seconds(30)));
        assert!(t.open(&utc().add_seconds(60)));
        t.declare_continuation();
        assert!(t.open(&utc().add_seconds(105)));
        assert!(!t.open(&utc().add_seconds(120)));
    }

    #[test]
    fn b21_declared_carry_accepts_adjacent_and_same_parity_once() {
        let mut live = Timeline::default();
        assert!(!live.open(&utc()));
        assert!(live.open(&utc().add_seconds(30)));
        let mut replay = Replay::new(Plan::default());
        for seconds in [0, 30, 45, 75] {
            let (s, reset) = replay.select("rx", None, seconds != 0).unwrap();
            assert_eq!(reset, seconds == 0);
            assert!(!s.open_slot(&utc().add_seconds(seconds)));
        }
        assert!(replay
            .session
            .as_mut()
            .unwrap()
            .open_slot(&utc().add_seconds(105)));
    }

    #[test]
    fn b21_declared_carry_rejects_duplicate_reverse_and_excess_gap() {
        for gap in [0, -15, -30, 1, 29, 31, 45, 60, 86430] {
            let mut time = Timeline::default();
            assert!(!time.open(&utc()));
            time.declared = true;
            assert!(time.open(&utc().add_seconds(gap)));
            assert!(!time.open(&utc().add_seconds(gap + 15)));
        }
    }

    #[test]
    fn b21_new_segment_retune_and_source_change_isolate_history() {
        let mut replay = Replay::new(Plan::default());
        assert!(replay.select("rx", None, true).is_err());
        for (source, dial, carry) in [
            ("a", Some(14074000), false),
            ("a", Some(14074000), false),
            ("b", Some(14074000), true),
            ("b", Some(7074000), true),
            ("b", None, true),
        ] {
            let (s, reset) = replay.select(source, dial, carry).unwrap();
            assert!(reset);
            assert_eq!(s.period, 0);
            assert!(!s.open_slot(&utc()));
            s.period = 1;
        }
    }
}

// Child access is limited to the committed boundaries of this Replay owner.
#[path = "checkpoint.rs"]
#[cfg(any(test, feature = "receiver-lab"))]
mod checkpoint;
