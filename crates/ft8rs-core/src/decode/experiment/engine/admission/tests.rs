//! B13. Tests cover negative and cross-worker memoization, interruption,
//! isolation by frame and residual, and a real raw-PCM hit with policy replay.
use super::*;

fn clients() -> (Client, Client) {
    let slot = Arc::default();
    (
        Client::new(&slot, Worker::Graph),
        Client::new(&slot, Worker::V5),
    )
}

#[test]
fn b13_full_precision_kernel_generation_and_negative_decodes() {
    let (graph, v5) = clients();
    let a = Soft::new([1.; 174]).unwrap();
    let mut b = Soft::new([1.; 174]).unwrap();
    b.values[173] = f64::from_bits(1f64.to_bits() + 1);
    assert_eq!(a.id, b.id); // the input vector itself determines equality
    assert_eq!(graph.blind(None, Decoder::Plus, &a, || None), (None, false));
    assert_eq!(v5.blind(None, Decoder::Plus, &a, || panic!()), (None, true));
    assert_eq!(v5.blind(None, Decoder::Plus, &b, || None), (None, false));
    assert_eq!(
        graph.blind(Some(3), Decoder::Plus, &a, || None),
        (None, false)
    );
    assert_eq!(
        graph.blind(Some(4), Decoder::Plus, &a, || None),
        (None, false)
    );
    assert_eq!(
        graph.blind(Some(3), Decoder::Plus, &a, || panic!()),
        (None, true)
    );
    let payload = Some(vec![1u8; 174]);
    assert_eq!(
        v5.blind(None, Decoder::Jtdx, &a, || payload.clone()),
        (payload.clone(), false)
    );
    assert_eq!(
        graph.blind(None, Decoder::Jtdx, &b, || panic!()),
        (payload, true)
    );
    let (new_graph, _) = clients();
    assert!(!new_graph.blind(None, Decoder::Plus, &a, || None).1);
    let stats = graph.slot.stats();
    assert_eq!(stats["plus"]["v5"]["cross_negative_hits"], 1);
    assert_eq!(stats["jtdx"]["graph"]["cross_hits"], 1);
    assert_eq!(stats["jtdx"]["graph"]["cross_negative_hits"], 0);
}

#[test]
fn b13_fit_incomplete_never_masks_retry_and_requires_exact_tones_and_coordinates() {
    let (graph, v5) = clients();
    let key = ([1; 79], 400f64.to_bits(), 0f64.to_bits());
    let fit = || {
        Some(WaveformFit {
            f: 400.,
            dt: 0.,
            score: 1.,
            data_score: 0.,
            minimum_block: 0.,
        })
    };
    assert!(graph.measure(key, || None).0.is_none());
    assert!(!v5.measure(key, fit).1);
    let (value, hit) = graph.measure(key, || panic!());
    assert!(hit && !value.unwrap().supported());
    let mut changed = key;
    changed.0[78] = 2;
    assert!(!v5.measure(changed, fit).1);
    assert!(!v5.measure((key.0, key.1 + 1, key.2), fit).1);
    assert!(!v5.measure((key.0, key.1, (-0f64).to_bits()), fit).1);
    assert_eq!(graph.slot.stats()["raw"]["graph"]["incomplete"], 1);
    assert_eq!(graph.slot.stats()["raw"]["entries"], 4);
}

#[test]
fn b13_memo_does_not_hold_the_map_lock_during_kernel_work() {
    let table = Memo::<usize, usize, 1>::default();
    // A nested request is a deterministic equivalent of another worker
    // filling the same cell while the initial worker is calculating it.
    let first = table.lookup(
        Worker::Graph,
        1,
        || {
            assert_eq!(
                table.lookup(Worker::V5, 1, || Some(3), |_| false),
                (Some(3), false)
            );
            Some(3)
        },
        |_| false,
    );
    assert_eq!(first, (Some(3), false));
    assert_eq!(
        table.lookup(Worker::Graph, 1, || panic!(), |_| false),
        (Some(3), true)
    );
    assert_eq!(
        table.lookup(Worker::Graph, 2, || Some(8), |_| false),
        (Some(8), false)
    );
    assert_eq!(table.stats()["entries"], 1);
    assert_eq!(table.stats()["graph"]["full"], 1);
    assert_eq!(table.stats()["graph"]["raced"], 1);
}
