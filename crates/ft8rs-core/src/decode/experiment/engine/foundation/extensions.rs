//! B26 example. An independent implementation and one registration.
//! It receives exactly the same transport, cache and replay as built-ins.
use super::Registry;
fn scale((x, n): &(Vec<f32>, usize)) -> Vec<f32> {
    let mut out: Vec<_> = x.iter().take(*n).map(|v| v * 32768.).collect();
    out.resize(*n, 0.);
    out
}
pub(super) fn register(r: &mut Registry) {
    r.provide("audio.dd8", "dd8.iter.v1", scale).unwrap();
}
#[cfg(test)]
mod tests {
    use super::super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[test]
    fn b26_registration_drives_execution_cache_and_replay() {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let mut r = assemble();
        assert!(r.provide("audio.dd8", "bad", |_: &u8| false).is_err());
        assert!(r.provide("audio.dd8", "dd8.iter.v1", super::scale).is_err());
        r.provide("audio.dd8", "fixture.scale", |input: &(Vec<f32>, usize)| {
            COUNT.fetch_add(1, Ordering::SeqCst);
            super::scale(input)
        })
        .unwrap();
        r.configure([("audio.dd8".into(), "fixture.scale".into())].into())
            .unwrap();
        let p = Port::<(Vec<f32>, usize), Vec<f32>>::new("audio.dd8");
        let input = (vec![0.25f32, -0.0], 3usize);
        let _slot = crate::reuse::lock_test_slot();
        crate::reuse::begin(None).unwrap();
        let (a, h) = p.invoke(&r, input.clone(), None);
        assert!(!h);
        assert_eq!(a.bytes(), vec![8192f32, -0.0, 0.0].bytes());
        assert!(p.invoke(&r, input.clone(), None).1);
        let (_, cache) = crate::reuse::finish();
        crate::reuse::begin(Some(&cache)).unwrap();
        assert!(p.invoke(&r, input.clone(), None).1);
        r.configure(Default::default()).unwrap();
        assert!(!p.invoke(&r, input.clone(), None).1);
        crate::reuse::finish();
        assert_eq!(COUNT.load(Ordering::SeqCst), 1);
        assert_eq!(
            (r.resolve("audio.dd8", Some("fixture.scale"))
                .unwrap()
                .1
                .runner)(&input.bytes())
            .unwrap(),
            a.bytes()
        );
        assert_eq!(COUNT.load(Ordering::SeqCst), 2);
    }
}
#[cfg(test)]
#[test]
fn b26_register_search_down_soft_fec_without_controller_edits() {
    use super::{assemble, wire::Wire, Port};
    use crate::decode::lib_jtdx::sync8::{Sync8Config, SyncCandidate};
    use rustfft::num_complex::Complex32;
    let mut r = assemble();
    r.provide(
        "search.jtdx",
        "fixture.scan",
        |_: &(Vec<f32>, Sync8Config)| {
            vec![SyncCandidate {
                freq: 1250.,
                ..Default::default()
            }]
        },
    )
    .unwrap();
    r.provide(
        "down.gate",
        "fixture.down",
        |x: &(Vec<Complex32>, usize, Vec<f32>)| x.0.clone(),
    )
    .unwrap();
    r.provide(
        "soft.graph.maxlog",
        "fixture.soft",
        |_: &(crate::decode::lib_jtdx::ft8_downsample::ComplexC, isize)| Some([1f64; 174]),
    )
    .unwrap();
    r.provide("fec.nn.osd", "fixture.fec", |_: &(Vec<f32>, usize)| {
        Some(([1u8; 174], 0f64))
    })
    .unwrap();
    r.configure(
        [
            ("search.jtdx", "fixture.scan"),
            ("down.gate", "fixture.down"),
            ("soft.graph.maxlog", "fixture.soft"),
            ("fec.nn.osd", "fixture.fec"),
        ]
        .map(|(p, k)| (p.to_owned(), k.to_owned()))
        .into(),
    )
    .unwrap();
    let cfg = Sync8Config::from_stream(&crate::StreamDecodeConfig::default(), 1, 2., 0.);
    macro_rules! check {
        ($port:literal,$v:expr,$output:ty,$extract:expr) => {{
            let x = $v;
            let p = Port::<_, $output>::new($port);
            let y = p.invoke(&r, x.clone(), None).0;
            assert!(($extract)(&y));
            let (_, e) = r.resolve($port, None).unwrap();
            assert_eq!(y.bytes(), (e.runner)(&x.bytes()).unwrap());
        }};
    }
    check!(
        "search.jtdx",
        (vec![0f32], cfg),
        Vec<SyncCandidate>,
        |v: &Vec<SyncCandidate>| v[0].freq == 1250.
    );
    check!(
        "down.gate",
        (vec![Complex32::new(1., 0.)], 1usize, vec![1f32]),
        Vec<Complex32>,
        |v: &Vec<Complex32>| v[0].re == 1.
    );
    check!(
        "soft.graph.maxlog",
        (
            crate::decode::lib_jtdx::ft8_downsample::ComplexC::zeroed(),
            1isize
        ),
        Option<[f64; 174]>,
        |v: &Option<[f64; 174]>| v.unwrap()[0] == 1.
    );
    check!(
        "fec.nn.osd",
        (vec![0f32], 1usize),
        Option<([u8; 174], f64)>,
        |v: &Option<([u8; 174], f64)>| v.unwrap().0[0] == 1
    );
}

#[test]
fn b26_variants_registered_before_defaults_cannot_shadow_primary() {
    let r = super::assemble();
    let p = "align.gate.align";
    assert_eq!(r.resolve(p, None).unwrap().0, "gate.align.v1");
    assert_eq!(
        r.resolve(p, Some("gate.coherent_align.v1")).unwrap().0,
        "gate.coherent_align.v1"
    );
    assert_eq!(r.resolve("soft.gate", None).unwrap().0, "gate.features.v1");
}
