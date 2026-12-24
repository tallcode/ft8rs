use super::*;
use crate::plan::{Plan, Task};
use serde_json::{json, Value};
use std::time::Instant;

fn config() -> Value {
    serde_json::from_str(include_str!("../configs/current.json")).unwrap()
}
fn parse(v: Value) -> Result<crate::plan::Execution, String> {
    serde_json::from_value::<Plan>(v)
        .map_err(|e| e.to_string())?
        .execution()
}
#[test]
fn b24_native_recipe_validation() {
    let mut v = config();
    let e = parse(v.clone()).unwrap();
    assert_eq!(e.lane(Task::Agc).cycles(), 3);
    assert_eq!(e.lane(Task::Plus).post().count(), 5);
    for (key, x) in [
        ("cycles", json!(0)),
        ("cycles", json!(4)),
        ("view", json!("raw")),
        ("ap", json!("off")),
    ] {
        let mut bad = v.clone();
        bad["runtime"]["native"]["agc"][key] = x;
        assert!(parse(bad).is_err());
    }
    v["runtime"]["native"]["plus"]["post"] = json!(["repeat", "repeat"]);
    assert!(parse(v).is_err());
}
#[test]
fn b24_scan_namespace_and_closed_ordinal() {
    let slot = Slot::default();
    let j = Lane::jtdx(false);
    slot.drive(j, Stage::Finish, || {
        j.round(3, 1);
        j.peaks([(1200., 0.3, 1.)]);
        let a = Lane::jtdx(true);
        slot.drive(a, Stage::Finish, || {
            a.peaks([(500., -0.5, 2.)]);
        });
        assert_eq!(current(), j);
    });
    let (pass, band, p) = slot.read("jtdx", 0, Instant::now()).unwrap();
    assert_eq!((pass, band, p[0].f), (3, 1, 1200.));
    assert_eq!(slot.read("agc", 0, Instant::now()).unwrap().2[0].f, 500.);
    assert_eq!(slot.read("jtdx", 1, Instant::now()).unwrap().2.len(), 0);
    assert!(slot.read("plus", 0, Instant::now()).is_err());
}
#[test]
fn b24_independent_routing_and_post_order() {
    let mut v = config();
    v["runtime"]["native"]["plus"]["post"] = json!(["cq_retry", "local_retry"]);
    v["runtime"]["native"]["agc"]["ap"] = json!(false);
    let e = parse(v.clone()).unwrap();
    assert_eq!(
        e.lane(Task::Plus).post().collect::<Vec<_>>(),
        vec![Stage::CqRetry, Stage::LocalRetry]
    );
    assert!(e.lane(Task::Jtdx).ap() && !e.lane(Task::Agc).ap());
    v["runtime"]["routes"][0]["scan"] = json!(0);
    assert!(parse(v).is_err());
}
#[test]
fn b24_native_scans_do_not_claim_ft8_ml_features() {
    let mut v = config();
    let r = v["runtime"]["routes"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap();
    assert_eq!(r["source"], "native_agc");
    r["order"] = json!("xgboost");
    assert!(parse(v).unwrap_err().contains("XGBoost"));
}
#[test]
fn b24_recovery_inherits_kernel_settings_but_never_persistent_history() {
    let mut v = config();
    for key in ["deep", "signal_memory", "cancel", "ap"] {
        v["runtime"]["native"]["jtdx"][key] = json!(false);
    }
    v["runtime"]["native"]["jtdx"]["cycles"] = json!(1);
    let e = parse(v).unwrap();
    let lane = e.lane(Task::Jtdx).recovery();
    assert_eq!(lane.cycles(), 1);
    for stage in [
        Stage::Deep,
        Stage::SignalMemory,
        Stage::Cancel,
        Stage::Ap,
        Stage::History,
    ] {
        assert_eq!(
            lane.optional::<usize>(stage, || panic!("unbound component ran")),
            None
        );
        assert!(e.lane(Task::Agc).enabled(stage));
    }
    let plus = e.lane(Task::Plus).recovery();
    assert_eq!(plus.post().count(), 0);
    assert!(
        !plus.enabled(Stage::Peer) && !plus.enabled(Stage::History) && !plus.enabled(Stage::Compat)
    );
}

#[test]
fn b25_typed_native_ports_are_compiled_per_owner() {
    use super::fec::{JtdxFec, PlusFec};
    let mut v = config();
    let e = parse(v.clone()).unwrap();
    assert_eq!(e.lane(Task::Plus).plus_fec(), PlusFec::Plus);
    assert_eq!(e.lane(Task::Jtdx).jtdx_fec(), JtdxFec::Jtdx);
    v["runtime"]["native"]["plus"]["fec"] = json!("jtdx");
    v["runtime"]["native"]["agc"]["fec"] = json!("plus_bp");
    v["runtime"]["native"]["graph_fec"] = json!("plus_bp");
    let e = parse(v.clone()).unwrap();
    assert_eq!(e.lane(Task::Plus).plus_fec(), PlusFec::Jtdx);
    assert_eq!(e.lane(Task::Jtdx).jtdx_fec(), JtdxFec::Jtdx);
    assert_eq!(e.lane(Task::Agc).jtdx_fec(), JtdxFec::PlusBp);
    assert_eq!(
        Lane::graph_for(e.runtime.native).jtdx_fec(),
        JtdxFec::PlusBp
    );
    assert_eq!(e.lane(Task::Plus).recovery().plus_fec(), PlusFec::Jtdx);
    v["runtime"]["native"]["agc"]["fec"] = json!("plus");
    assert!(
        parse(v).is_err(),
        "Plus OSD cannot provide signed errors and dmin"
    );
}

#[test]
fn b25_native_misses_wait_for_terminal_outcomes_without_delaying_coordinates() {
    use super::Outcome::{Hit, Miss, Unknown};
    let slot = Slot::default();
    for lane in [
        Lane::plus(Default::default()),
        Lane::jtdx(false),
        Lane::jtdx(true),
    ] {
        let name = lane.label();
        slot.drive(lane, Stage::Finish, || {
            lane.visit(1, 3, || {
                lane.peaks([
                    (700.0, 0.5, 8.0),
                    (701.0, 0.5, 3.0),
                    (702.0, 0.5, 2.0),
                    (703.0, 0.5, 0.0),
                ]);
                let early = slot.peek(name, 0).unwrap().unwrap();
                assert_eq!(early.points.len(), 4);
                assert!(early.completed.is_none());
                assert!(slot.peek_misses(name, 0).is_none());
                assert!(lane.candidate(0, || Some(123)).is_some());
                assert!(lane.candidate::<()>(1, || None).is_none());
                // Rank 2 did not run. An absent event is never a miss.
                assert!(lane.candidate(3, || Some(456)).is_some());
                assert!(slot.peek_misses(name, 0).is_none());
            });
            let done = slot.peek_misses(name, 0).unwrap().unwrap();
            assert_eq!((done.pass, done.band, done.phase), (1, 3, Stage::Finish));
            assert_eq!(
                done.completed.as_deref().unwrap(),
                [Hit, Miss, Unknown, Hit]
            );
            assert_eq!(done.points[1].f, 701.0);
            lane.visit(2, 3, || lane.peaks([]));
            assert!(slot
                .peek_misses(name, 1)
                .unwrap()
                .unwrap()
                .completed
                .unwrap()
                .is_empty());
        });
        assert!(matches!(
            slot.peek_misses(name, 2),
            Some(Err("not_triggered"))
        ));
    }
}

#[test]
fn b25_native_restored_outcomes_keep_absolute_ranks_and_legacy_unknown() {
    let slot = Slot::default();
    let lane = Lane::plus(Default::default());
    slot.drive(lane, Stage::Early, || {
        lane.round(1, 41);
        lane.peaks([(509., 0.01, 0.), (511., -0.07, 1.)]);
        lane.restore_outcomes(vec![Outcome::Hit, Outcome::Miss]);
        lane.round(2, 41);
        lane.peaks([(509., 0.01, 1.)]);
    });
    assert_eq!(
        slot.peek_misses("plus", 0)
            .unwrap()
            .unwrap()
            .completed
            .as_deref()
            .unwrap(),
        [Outcome::Hit, Outcome::Miss]
    );
    assert_eq!(
        slot.peek_misses("plus", 1)
            .unwrap()
            .unwrap()
            .completed
            .as_deref()
            .unwrap(),
        [Outcome::Unknown]
    );
}
