//! Contracts for JTDX dd8 and sync8 (ft8rs 7271a73 lib_jtdx).
use super::*;
use crate::decode::lib_jtdx::sync8::{sync8, Sync8Config, SyncCandidate};
const PCM: Port<(Vec<f32>, usize), Vec<f32>> = Port::new("audio.dd8");
const SCAN: Port<(Vec<f32>, Sync8Config), Vec<SyncCandidate>> = Port::new("search.jtdx");
pub(crate) fn dd8(samples: &[f32], n: usize) -> Vec<f32> {
    PCM.run_shared((samples.to_vec(), n), 5)
}
pub(crate) fn scan_jtdx(dd: &[f32], config: Sync8Config) -> Vec<SyncCandidate> {
    SCAN.run((dd.to_vec(), config))
}
pub(super) fn register(r: &mut Registry) {
    r.add(&AGC, "jtdx.agccft8.v1", |(x, a, b, force)| {
        let mut out = x.clone();
        let result = crate::decode::lib_jtdx::agccft8::agccft8(&mut out, *a, *b, *force);
        (out, result.lagccbail, result.forcedt)
    });
    r.add(&PCM, "dd8.scale.v1", |(x, n)| {
        (0..*n)
            .map(|i| x.get(i).map_or(0., |a| a * 32768.))
            .collect()
    });

    r.add(&DOWN, "jtdx.channels.v1", channel);
    r.add(&SCAN, "jtdx.sync8.v1", |(x, config)| sync8(x, *config));
}
crate::foundation::wire::fields!(
    Sync8Config,
    nfa,
    nfb,
    syncmin,
    nfqso,
    jzb,
    jzt,
    swl,
    ipass,
    lqsothread,
    ncandthin,
    filter,
    ndtcenter,
    lagcc,
    lagccbail,
    nfawide,
    nfbwide
);
crate::foundation::wire::fields!(SyncCandidate, freq, dt, sync, lcq, sort_metric);

// JTDX 2a0e2be ft8_downsample.f90 via unchanged ft8rs ft8_downsample.
// A cached FFT is scoped to one immutable dd8, even inside a residual round.
use crate::decode::lib_jtdx::ft8_downsample::{
    ft8_downsample, ComplexC, DownsampleOutput, DownsampleWorkspace,
};
// Lossless padding. Do not reserve full virtual channels if no QSO uses
// them. Negative zero is a non-padding sample. Every signed bit survives.
impl Wire for ComplexC {
    fn put(&self, out: &mut Vec<u8>) {
        for x in [&self.re, &self.im] {
            let first = x.iter().position(|v| v.to_bits() != 0).unwrap_or(x.len());
            let end = x
                .iter()
                .rposition(|v| v.to_bits() != 0)
                .map_or(first, |i| i + 1);
            x.len().put(out);
            first.put(out);
            (end - first).put(out);
            for v in &x[first..end] {
                v.put(out)
            }
        }
    }
    fn read(b: &mut &[u8]) -> Option<Self> {
        fn plane(b: &mut &[u8]) -> Option<Vec<f64>> {
            let n = usize::read(b)?;
            let first = usize::read(b)?;
            let end = first.checked_add(usize::read(b)?)?;
            if n > crate::decode::lib_jtdx::ft8_downsample::C_LEN || end > n {
                return None;
            }
            let mut x = vec![0f64; n];
            for v in &mut x[first..end] {
                *v = f64::read(b)?
            }
            Some(x)
        }
        Some(Self {
            re: plane(b)?,
            im: plane(b)?,
        })
    }
}
#[test]
fn b26_virtual_channel_padding_is_bit_exact() {
    let mut x = ComplexC::zeroed();
    x.re[1] = -0.;
    x.im[8] = f64::from_bits(0x7ff8000000000001);
    let bytes = x.bytes();
    assert!(bytes.len() < 100);
    let y = ComplexC::decode(&bytes).unwrap();
    assert_eq!(y.re[1].to_bits(), (-0f64).to_bits());
    assert_eq!(x.im[8].to_bits(), y.im[8].to_bits());
    assert_eq!(x.bytes(), y.bytes());
}

crate::foundation::wire::fields!(DownsampleOutput, c0, c2, c3);
type DownsampleInput = (Block<Vec<f32>>, f32, usize, bool);
const DOWN: Port<DownsampleInput, DownsampleOutput> = Port::new("down.jtdx");
#[derive(Default)]
pub(crate) struct JBank(Option<Block<Vec<f32>>>);
impl JBank {
    #[expect(
        clippy::too_many_arguments,
        reason = "keep borrowed inputs and mutable receiver state separate"
    )]
    pub(crate) fn down(
        &mut self,
        pcm: &[f32],
        fresh: bool,
        hz: f32,
        n: usize,
        high: bool,
        sub: &mut bool,
        pos: &mut usize,
        frequencies: &[f32],
    ) -> DownsampleOutput {
        // The caller owns invalidation flags. Use exactly the upstream 50 Hz rule.
        let nearby = *sub && frequencies.iter().take(*pos).any(|&f| (hz - f).abs() < 50.);
        if nearby {
            *sub = false
        }
        if fresh || nearby || self.0.is_none() {
            self.0 = Some(Block::new(pcm.to_vec()));
            *pos = 0
        }
        DOWN.run((self.0.as_ref().unwrap().clone(), hz, n, high))
    }
}
fn channel((pcm, hz, n, high): &(Block<Vec<f32>>, f32, usize, bool)) -> DownsampleOutput {
    thread_local! {static PLAN:std::cell::RefCell<(Option<[u8;32]>,DownsampleWorkspace)>=Default::default();}
    PLAN.with(|plan| {
        let mut plan = plan.borrow_mut();
        let fresh = plan.0 != Some(pcm.id());
        let mut out = DownsampleOutput::default();
        ft8_downsample(
            &mut plan.1,
            pcm,
            fresh,
            *hz,
            *n,
            *high,
            &mut false,
            &mut 0,
            &[],
            &mut out,
        );
        plan.0 = Some(pcm.id());
        out
    })
}

type AgcInput = (Vec<f32>, i32, i32, bool);
pub(crate) const AGC: Port<AgcInput, (Vec<f32>, bool, f32)> = Port::new("audio.agc");
