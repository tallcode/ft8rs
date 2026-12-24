//! B15 compares the cross-path wrappers against the B14 graph on unchanged
//! inputs. No labels, accepted messages, or artificial signals are injected
//! into any receiver. The encoded test word checks the FEC interface only.
use super::super::peaks::{Peak, Source};
use super::*;
use crate::decode::packjt77::pack77;
use std::time::Duration;

const RADIO: [Kernel; 3] = [Kernel::Own, Kernel::Plus, Kernel::Jtdx];

fn input(pcm: &[f32]) -> Input<'_> {
    Input {
        pcm,
        lo: 200.,
        hi: 3000.,
        deadline: Instant::now() + Duration::from_secs(30),
    }
}

fn measurement(p: Point) -> Peak {
    Peak {
        src: Source::B,
        f: p.f,
        dt: p.dt,
        score: p.score,
        rank: p.score,
        version: 0,
        index: 0,
        cq: false,
    }
}

#[test]
fn b15_radio_blind_positive_is_one_and_rejects_invalid_llr() {
    let word: [u8; 174] = encode174_91(&pack77("CQ K1ABC FN42")).try_into().unwrap();
    let values = word.map(|b| if b == 1 { 5. } else { -5. });
    for k in [Kernel::Plus, Kernel::Jtdx] {
        assert_eq!(fec(k, &values), Some(word));
        assert_eq!(fec(k, &[0.; 174]), None);
        let mut bad = values;
        bad[27] = f32::NAN;
        assert_eq!(fec(k, &bad), None);
    }
    assert_eq!(fec(Kernel::Own, &values), None);
}

#[test]
fn registered_scans_and_split_jtdx_match_direct_paths_on_silence() {
    use super::super::native::Native;
    let samples = vec![0.; 180_000];
    let frame = Frame::new(&samples);
    let view = plus::View::new(&samples, false);
    let legacy = Pool::scan(frame.raw(), &samples, &view, 0, None);
    let registered = Pool::scan_registered(frame.raw(), &samples, &view, 0, None);
    assert_eq!(
        serde_json::to_value(legacy).unwrap(),
        serde_json::to_value(registered).unwrap()
    );
    let point = Point::new(1250., 0., 1.);
    let mut native = Native::new(true, Some(&samples));
    let mut front = jtdx::Downconverter::new(&samples);
    assert!(native.run(measurement(point), &mut front, false).is_none());
    for kernel in RADIO {
        assert!(scan(kernel, input(&samples)).is_empty());
    }
}
