//! Compare the original control loop with the new scheduler by observing
//! the Native trait. Both sides delegate every operation to D.
use super::*;
use crate::decode::ft4::receive;
use std::cell::RefCell;

type FecTrace = ([u32; 174], [i8; 174], bool, bool, Option<[u8; 174]>);

#[derive(Default, PartialEq, Debug)]
struct Tape {
    frames: Vec<(usize, usize)>,
    ranges: Vec<[(i32, i32); 3]>,
    raw: Vec<Vec<u32>>,
    passes: Vec<FecTrace>,
    unpack: Vec<([u8; 77], Option<String>)>,
    display: Vec<(String, usize, u32, Option<Vec<String>>)>,
    finish: Vec<(usize, u32)>,
}
thread_local! { static LOG: RefCell<Tape> = RefCell::default(); }
fn take() -> Tape {
    LOG.with(|v| v.take())
}

#[derive(Default)]
struct Watch<D>(D);
impl<D: Native> Native for Watch<D> {
    const JTDX: bool = D::JTDX;
    const N: usize = D::N;
    const FFT: usize = D::FFT;
    const RADIUS: usize = D::RADIUS;
    const MIN_HZ: f32 = D::MIN_HZ;
    const MIN_PEAK: f32 = D::MIN_PEAK;
    const LIMIT: usize = D::LIMIT;
    fn prepare(&self, x: &mut [f32], cfg: &Config, p: &mut FftPlanner<f32>) {
        self.0.prepare(x, cfg, p);
    }
    fn limits(lo: f32, hi: f32, df: f32) -> (usize, usize) {
        D::limits(lo, hi, df)
    }
    fn window() -> Vec<f32> {
        D::window()
    }
    fn frame(x: &[f32], i: usize, n: usize, w: &[f32], out: &mut [C]) {
        LOG.with(|v| v.borrow_mut().frames.push((i, n)));
        D::frame(x, i, n, w, out)
    }
    fn weight_edges(x: &mut [C]) {
        D::weight_edges(x)
    }
    fn ranges(&self, swl: bool) -> [(i32, i32); 3] {
        let r = self.0.ranges(swl);
        LOG.with(|v| v.borrow_mut().ranges.push(r));
        r
    }
    fn sigma(x: &[f32], s: f32) -> f32 {
        LOG.with(|v| {
            v.borrow_mut()
                .raw
                .push(x.iter().map(|x| x.to_bits()).collect())
        });
        D::sigma(x, s)
    }
    fn pack(msg: &str) -> Option<[u8; 77]> {
        D::pack(msg)
    }
    fn fec(x: &[f32; 174], mask: &[i8; 174], deep: bool, near: bool) -> Option<[u8; 174]> {
        let r = D::fec(x, mask, deep, near);
        LOG.with(|v| {
            v.borrow_mut()
                .passes
                .push((x.map(f32::to_bits), *mask, deep, near, r))
        });
        r
    }
    fn unpack(&self, bits: &[u8; 77], cfg: &Config) -> Option<String> {
        let r = self.0.unpack(bits, cfg);
        LOG.with(|v| v.borrow_mut().unpack.push((*bits, r.clone())));
        r
    }
    fn display(
        &self,
        msg: String,
        bits: &[u8; 77],
        ap: usize,
        snr: f32,
        cfg: &Config,
    ) -> Option<Vec<String>> {
        let r = self.0.display(msg.clone(), bits, ap, snr, cfg);
        LOG.with(|v| {
            v.borrow_mut()
                .display
                .push((msg, ap, snr.to_bits(), r.clone()))
        });
        r
    }
    fn finish(&mut self, n: usize, sum: f32) {
        LOG.with(|v| v.borrow_mut().finish.push((n, sum.to_bits())));
        self.0.finish(n, sum)
    }
}

trait State: Native + Default {
    fn check_state(&self, other: &Self);
}
impl State for Jtdx {
    fn check_state(&self, other: &Self) {
        assert_eq!(self.avexdt.to_bits(), other.avexdt.to_bits());
        assert!(
            serde_json::to_vec(&self.book.snapshot()).unwrap()
                == serde_json::to_vec(&other.book.snapshot()).unwrap()
        );
    }
}
impl State for Wsjtx {
    fn check_state(&self, other: &Self) {
        for i in 0..1024 {
            assert_eq!(self.0.lookup10(i), other.0.lookup10(i));
        }
        for i in 0..4096 {
            assert_eq!(self.0.lookup12(i), other.0.lookup12(i));
        }
        let calls = self.0.get_calls();
        assert_eq!(calls, other.0.get_calls());
        for call in &calls {
            let k = crate::decode::packjt77::ihashcall(call, 22);
            assert_eq!(self.0.lookup22(k), other.0.lookup22(k));
        }
    }
}
fn compare<D: State>(cfg: &Config, slots: &[&[f32]]) {
    let mut original = Watch::<D>::default();
    let mut split = Watch::<D>::default();
    let mut cached = D::default();

    for (slot, &pcm) in slots.iter().enumerate() {
        let view = AudioView {
            pcm,
            input: Input::Slot,
        };
        let capture = |h: Hit| (serde_json::to_vec(&h.row).unwrap(), h.code);
        let mut a = vec![];
        let mut b = vec![];
        let mut c = vec![];
        receive(&mut original, cfg, pcm, |h| {
            a.push(capture(h));
            Ok(())
        })
        .unwrap();
        let tape = take();
        let mut engine = Engine::default();
        engine.solver.bypass = true;
        engine
            .drive(&mut split, cfg, view, |h| {
                b.push(capture(h.hit));
                Ok(())
            })
            .unwrap();
        let replay = take();
        assert!(tape == replay, "native stage sequence at {slot}");
        assert_eq!(a, b);
        let mut live = Engine::default();
        live.drive(&mut cached, cfg, view, |h| {
            c.push(capture(h.hit));
            Ok(())
        })
        .unwrap();
        assert_eq!(a, c);
        original.0.check_state(&split.0);
        original.0.check_state(&cached);
        assert_eq!(live.solver.requests, tape.passes.len());
        for (id, scan) in engine.pool.scans().iter().enumerate() {
            assert_eq!(scan.origin.round, id);
            assert_eq!(scan.origin.input, Input::Slot);
            assert_eq!(scan.points.len(), scan.outcomes.len());
            for (rank, p) in scan.points.iter().enumerate() {
                assert_eq!((p.scan, p.rank), (id, rank));
            }
        }
        assert!(live.solver.reused <= live.solver.requests);
        assert!(!tape.frames.is_empty());
        if slot == 0 {
            assert!(!a.is_empty(), "test carrier must reach publication");
        }
    }
}
// A rectangular test carrier with one data word. Test the same observations
// through the original loop, split stages and cache without external fixtures.
fn test_slot() -> Vec<f32> {
    let mut seed = 17u32;
    let mut pcm: Vec<_> = (0..90_000)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as i32 as f32) / (i32::MAX as f32)
        })
        .collect();
    let word = crate::decode::experiment::ft4::mix::word("CQ K1ABC FN42").unwrap();
    let mut phase = 0f64;
    for (symbol, chunk) in pcm[6000..]
        .as_chunks_mut::<576>()
        .0
        .iter_mut()
        .take(103)
        .enumerate()
    {
        let tone = if symbol % 33 < 4 {
            COSTAS[symbol / 33][symbol % 33]
        } else {
            let j = 2 * (symbol - 4 * (symbol / 33 + 1));
            GRAY[(2 * word[j] + word[j + 1]) as usize]
        };
        let step = std::f64::consts::TAU * (950. / 12000. + tone as f64 / 576.);
        for x in chunk {
            *x += phase.sin() as f32;
            phase += step;
        }
    }
    pcm
}
#[test]
fn compare_owners_before_delivery() {
    let pcm = test_slot();
    let slots = [&pcm[..], &pcm[..72_576]];
    let mut cfg = Config {
        mode: crate::DecodeMode::Ft4,
        profile: crate::DecodeProfile::Hybrid,
        ..Default::default()
    };
    for pass in 0..3 {
        if pass == 1 {
            cfg.mycall = Some("K1ABC".into());
            cfg.hiscall = Some("W9XYZ".into());
            cfg.nQSOProgress = 3;
            cfg.nfqso = 950.;
            cfg.swl = true;
            cfg.filter = true;
        }
        if pass == 2 {
            cfg.ndepth = 1;
            cfg.lft8apon = false;
        }
        compare::<Wsjtx>(&cfg, &slots);
        let [plain, agc] = crate::decode::cooperative::observation::jtdx_branch_configs(&cfg);
        compare::<Jtdx>(&plain, &slots);
        compare::<Jtdx>(&agc, &slots);
    }
}

#[test]
fn expired_recovery_keeps_native_delivery_and_propagates_callback_failure() {
    use super::super::Receiver;
    use std::time::Instant;
    let mut cfg = Config {
        mode: crate::DecodeMode::Ft4,
        profile: crate::DecodeProfile::Hybrid,
        ..Default::default()
    };
    assert!(!cfg.hybrid_experiment);
    let pcm = test_slot();
    for exp in [false, true] {
        cfg.hybrid_experiment = exp;
        let receiver = || Receiver::new(Wsjtx::default(), Jtdx::default(), &cfg);
        let mut rows = Vec::new();
        let count = receiver()
            .run(&cfg, &pcm, Some(Instant::now()), |row| {
                rows.push(row.clone());
                Ok(())
            })
            .unwrap();
        assert_eq!(count, rows.len());
        assert!(rows.iter().any(|r| r.decode.msg == "CQ K1ABC FN42"));
        assert!(rows.iter().all(|r| !matches!(
            r.provenance,
            Source::Experiment | Source::CooperativeRecovery | Source::CandidateRetry
        )));
        let mut calls = 0;
        let err = receiver()
            .run(&cfg, &pcm, None, |_| {
                calls += 1;
                Err("stop".into())
            })
            .unwrap_err();
        assert_eq!(err, "stop");
        assert_eq!(calls, 1);
    }
}
