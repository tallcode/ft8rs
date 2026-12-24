use super::*;
use crate::{
    decode::experiment::neural::{kit::Ports, Stack},
    plan::Plan,
};
use serde_json::json;
use std::{sync::Arc, time::Duration};

fn base() -> serde_json::Value {
    serde_json::from_str(include_str!("../configs/modular.json")).unwrap()
}
#[test]
fn b15_declarative_presets_compile_and_roundtrip() {
    for k in [Kernel::Gate, Kernel::Reference] {
        let preset = Spec::preset(k);
        preset.validate(k).unwrap();
        let p = Program::compile(k, Some(preset));
        assert!(p.native_only(k));
        assert_eq!(
            serde_json::from_value::<Spec>(json!(preset)).unwrap(),
            preset
        );
        assert!(preset
            .validate(if k == Kernel::Gate {
                Kernel::Reference
            } else {
                Kernel::Gate
            })
            .is_err());
    }
    let val = base();
    let p = Plan::parse(&val.to_string()).unwrap();
    assert!(p.runtime.stack.has_reference() && p.runtime.stack.has_gate());
}
#[test]
fn b15_refuse_ambiguous_or_unsafe_sequences() {
    for (k, post) in [
        (Kernel::Gate, json!(["supplement", "freeze"])),
        (Kernel::Gate, json!(["freeze", "revisit"])),
        (Kernel::Gate, json!(["repeat", "focus"])),
        (Kernel::Reference, json!(["publish", "chase"])),
        (Kernel::Reference, json!(["rescan", "repeat", "publish"])),
        (Kernel::Reference, json!(["retry", "publish"])),
    ] {
        let mut v = json!(Spec::preset(k));
        v["post"] = post;
        assert!(serde_json::from_value::<Spec>(v)
            .unwrap()
            .validate(k)
            .is_err());
    }
    for (key, value) in [
        ("passes", json!(0)),
        ("limit", json!(0)),
        ("search", json!([])),
        ("search", json!(["gate", "gate"])),
        ("post", json!(["freeze", "freeze"])),
        ("borrow", json!(["plus"])),
        ("borrow", json!(["gate"])),
        ("fec", json!("unknown_fec")),
    ] {
        let mut v = json!(Spec::preset(Kernel::Gate));
        v[key] = value;
        assert!(
            serde_json::from_value::<Spec>(v).map_or(true, |s| s.validate(Kernel::Gate).is_err())
        );
    }
}
#[test]
fn b15_no_feedback_or_silent_provider_substitution() {
    let mut val = base();
    let h = &mut val["runtime"];
    h["reuse_v5"] = json!(false);
    for (k, key, borrow) in [
        (Kernel::Gate, "gate", "reference"),
        (Kernel::Reference, "reference", "gate"),
    ] {
        let mut flow = json!(Spec::preset(k));
        flow["search"] = json!([key, borrow]);
        flow["borrow"] = json!([borrow]);
        h["stack"][key]["flow"] = flow;
    }
    assert!(Plan::parse(&val.to_string()).unwrap_err().contains("cycle"));
    val["runtime"]["stack"]["reference"]["flow"] = json!(null);
    assert!(Plan::parse(&val.to_string()).is_ok());
    val["runtime"]["stack"]["lanes"] = json!("gate");
    assert!(Plan::parse(&val.to_string()).is_err());
}
#[test]
fn b15_pass_zero_is_single_assignment_never_reused_for_sic() {
    let ex = Arc::new(Exchange::default());
    let mut v = json!(Spec::preset(Kernel::Gate));
    v["search"] = json!(["gate", "plus"]);
    v["borrow"] = json!(["plus"]);
    v["limit"] = json!(3);
    let stack: Stack = serde_json::from_value(json!({"gate":{"flow":v}})).unwrap();
    let mut ports = Ports::bind(stack, stack.gate, Default::default()).for_gate();
    ports.exchange = Some(ex.clone());
    let p = |f| Point::new(f, 0., 0.);
    ex.offer(Kernel::Plus, [p(750.), p(850.)].into_iter());
    ex.offer(Kernel::Plus, [p(440.)].into_iter());
    let input = Input {
        pcm: &[],
        lo: 200.,
        hi: 3000.,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let local = || vec![p(1000.), p(1005.)];
    assert_eq!(
        ports.gather(0, input, local),
        vec![p(1000.), p(750.), p(1005.)]
    );
    assert_eq!(ports.gather(1, input, local), local());
    assert!(Exchange::default()
        .borrow(Kernel::Gate, Instant::now())
        .is_err());
}
#[test]
fn b15_cross_route_requires_publisher_and_valid_fec() {
    let mut plan = base();
    let route = json!({"source":"gate","align":"own","down":"reference","soft":"jtdx","fec":["bp","osd"],"limit":12,"publish":false});
    plan["runtime"]["routes"] = json!([route]);
    Plan::parse(&plan.to_string()).unwrap();
    for (field, invalid) in [
        ("source", json!("guess")),
        ("limit", json!(0)),
        ("fec", json!(["osd", "osd"])),
        ("unknown", json!("ignored")),
    ] {
        let mut val = plan.clone();
        val["runtime"]["routes"][0][field] = invalid;
        assert!(Plan::parse(&val.to_string()).is_err());
    }
    plan["runtime"]["pool"] = json!(false);
    assert!(Plan::parse(&plan.to_string()).is_err());
}

#[test]
fn b23_route_retries_use_prior_failures_only_and_need_no_graph_consumer() {
    use crate::pool::Directory;
    let mut plan = Plan::parse(&base().to_string()).unwrap();
    plan.branches.graph = false;
    let first = json!({"source":"plus","align":"plus","soft":"plus","fec":["bp"],"limit":1,"publish":false});
    let second = json!({"source":"plus","align":"plus","soft":"plus","fec":["plus"],"limit":4,"publish":false,"on_miss_of":0});
    let routes: Routes = serde_json::from_value(json!([first, second])).unwrap();
    routes.validate(&plan).unwrap();
    for (field, value) in [
        ("source", json!("jtdx")),
        ("on_miss_of", json!(1)),
        ("on_miss_of", json!(2)),
    ] {
        let mut bad = json!(routes);
        bad[1][field] = value;
        let invalid: Routes = serde_json::from_value(bad).unwrap();
        assert!(invalid.validate(&plan).is_err());
    }
    // Same coordinates, distinct source ranks. Do not retry unattempted
    // candidates simply because another subscriber missed that position.
    let mut directory = Directory::from_nodes(&[]);
    let p = Point::new(1050., 0.1, 0.5);
    directory.append("plus", 1, p);
    let expected = directory.append("plus", 0, p);
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut trace = vec![];
    routes
        .run(
            &Exchange::default(),
            &mut directory,
            &vec![0.; 180_000],
            Instant::now() + Duration::from_secs(10),
            &sender,
            &mut trace,
        )
        .unwrap();
    assert_eq!(trace.len(), 2);
    let retry = &trace[1]["passes"][0];
    assert_eq!(retry["requested"], 1);
    assert_eq!(retry["jobs"][0]["candidate"], expected);
    assert_eq!(retry["reused"]["align"], 1);
    assert_eq!(retry["reused"]["down"], trace[0]["passes"][0]["aligned"]);
    assert_eq!(retry["reused"]["soft"], trace[0]["passes"][0]["aligned"]);
    assert!(receiver.try_recv().is_err());
}
