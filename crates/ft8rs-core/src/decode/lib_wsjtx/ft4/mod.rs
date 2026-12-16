//! FT4 receiver port of WSJT-X lib/ft4_decode.f90 and lib/ft4/*.
//! The identical stages in JTDX use the same kernels, instantiated with its
//! own front end, timing, AP decisions, LDPC, unpacker and mutable state.
mod ap;
mod spectrum;
pub(crate) mod subtract;
mod sync;

use crate::decode::{decode174_91::decode174_91, packjt77};
use crate::stream::session::{
    StreamDecodeProvenance as Source, StreamDecodedWithProvenance as Row,
};
use crate::{HashCallBook, StreamDecodeConfig as Config, StreamDecodedMessage};
use rustfft::{num_complex::Complex32 as C, FftPlanner};
use std::collections::HashSet;

const COSTAS: [[usize; 4]; 4] = [[0, 1, 3, 2], [1, 0, 2, 3], [2, 3, 1, 0], [3, 2, 0, 1]];
const GRAY: [usize; 4] = [0, 1, 3, 2];
const RVEC: [u8; 77] = {
    let bytes = b"01001010010111101000100110110100101100001000101001111001010101011011111000101";
    let mut v = [0; 77];
    let mut i = 0;
    while i < 77 {
        v[i] = bytes[i] - b'0';
        i += 1;
    }
    v
};

pub(crate) trait Native {
    const JTDX: bool;
    const N: usize;
    const FFT: usize;
    const RADIUS: usize;
    const MIN_HZ: f32;
    const MIN_PEAK: f32;
    const LIMIT: usize;
    fn prepare(&self, _: &mut [f32], _: &Config, _: &mut FftPlanner<f32>) {}
    fn limits(low: f32, high: f32, df: f32) -> (usize, usize);
    fn window() -> Vec<f32>;
    fn frame(dd: &[f32], step: usize, steps: usize, window: &[f32], out: &mut [C]);
    fn weight_edges(_: &mut [C]) {}
    fn ranges(&self, swl: bool) -> [(i32, i32); 3];
    fn sigma(bits: &[f32], mean_square: f32) -> f32;
    fn pack(msg: &str) -> Option<[u8; 77]>;
    fn fec(llr: &[f32; 174], mask: &[i8; 174], deep: bool, near: bool) -> Option<[u8; 174]>;
    fn unpack(&self, bits: &[u8; 77], cfg: &Config) -> Option<String>;
    // None ends the native search. An empty batch rejects just this pass.
    fn display(
        &self,
        msg: String,
        _bits: &[u8; 77],
        _ap: usize,
        _snr: f32,
        _cfg: &Config,
    ) -> Option<Vec<String>> {
        Some(vec![msg])
    }
    fn finish(&mut self, _count: usize, _sum: f32) {}
}

#[derive(Default)]
pub(crate) struct Wsjtx(pub(crate) HashCallBook);
impl Native for Wsjtx {
    const JTDX: bool = false;
    const N: usize = 72576;
    const FFT: usize = 2304;
    const RADIUS: usize = 7;
    const MIN_HZ: f32 = 200.;
    const MIN_PEAK: f32 = 1.18;
    const LIMIT: usize = 200;
    fn limits(low: f32, high: f32, df: f32) -> (usize, usize) {
        (
            low.max((200. / df).round()) as usize,
            high.min((4910. / df).round()) as usize,
        )
    }
    fn window() -> Vec<f32> {
        crate::decode::nuttal_window::nuttal_window(Self::FFT)
            .into_iter()
            .map(|v| v as f32)
            .collect()
    }
    fn frame(dd: &[f32], step: usize, _: usize, window: &[f32], out: &mut [C]) {
        for ((x, d), w) in out.iter_mut().zip(&dd[step * 576..]).zip(window) {
            *x = C::new((1. / 300.) * d * w, 0.);
        }
    }
    fn ranges(&self, _: bool) -> [(i32, i32); 3] {
        [(108, 560), (560, 1012), (-344, 108)]
    }
    fn sigma(bits: &[f32], mean_square: f32) -> f32 {
        let var = mean_square - (bits.iter().sum::<f32>() / 206.).powi(2);
        if var > 0. {
            var.sqrt()
        } else {
            mean_square.sqrt()
        }
    }
    fn pack(msg: &str) -> Option<[u8; 77]> {
        let bits = packjt77::pack77_strict(msg)?;
        if bits[74..] != [0, 0, 1] || packjt77::unpack77(&bits, None)? != msg {
            return None;
        }
        bits.try_into().ok()
    }
    fn fec(llr: &[f32; 174], mask: &[i8; 174], deep: bool, near: bool) -> Option<[u8; 174]> {
        let osd = if !deep {
            -1
        } else if near {
            3
        } else {
            2
        };
        decode174_91(&llr.map(f64::from), mask, osd)?
            .cw
            .try_into()
            .ok()
    }
    fn unpack(&self, bits: &[u8; 77], cfg: &Config) -> Option<String> {
        packjt77::unpack77_with_context(
            bits,
            packjt77::UnpackContext::with_calls(
                Some(&self.0),
                cfg.mycall.as_deref(),
                cfg.hiscall.as_deref(),
            ),
        )
    }
}

pub(crate) struct Hit {
    pub row: Row,
    pub code: [u8; 174],
}

pub(crate) fn receive<D: Native>(
    state: &mut D,
    cfg: &Config,
    audio: &[f32],
    mut emit: impl FnMut(Hit) -> Result<(), String>,
) -> Result<(), String> {
    let mut dd = vec![0.; D::N];
    for (d, &a) in dd.iter_mut().zip(audio) {
        if a.is_finite() {
            *d = a;
        }
    }
    if dd.iter().all(|v| *v == 0.) {
        return Ok(());
    }
    let mut planner = FftPlanner::new();
    state.prepare(&mut dd, cfg, &mut planner);
    let priors = ap::Priors::new::<D>(cfg);
    let mut seen = HashSet::new();
    let mut sum = 0.;
    let mut count = 0;
    for _ in 0..if cfg.ndepth == 1 { 1 } else { 3 } {
        let before = seen.len();
        let candidates = spectrum::candidates::<D>(&dd, cfg, &mut planner);
        let mut fft: Vec<_> = dd.iter().map(|v| C::new(*v, 0.)).collect();
        planner.plan_fft_forward(D::N).process(&mut fft);
        for (f0, peak) in candidates {
            if D::JTDX && cfg.filter && !(cfg.nfa..=cfg.nfb).contains(&(f0.round() as f64)) {
                continue;
            }
            let coarse = spectrum::downsample::<D>(&fft, f0, false, &mut planner);
            let mut first = 0.;
            'segment: for (index, range) in state.ranges(cfg.swl).into_iter().enumerate() {
                let (sync, df, start) = sync::search(&coarse, range);
                if index == 0 {
                    first = sync;
                }
                let freq = f0 + df as f32;
                if sync < 1.2 || sync < first || freq <= 10. || freq >= 4990. {
                    continue;
                }
                let fine = spectrum::downsample::<D>(&fft, freq, true, &mut planner);
                let Some(metrics) = sync::metrics::<D>(&fine, start, &mut planner) else {
                    continue;
                };
                let mag = metrics[0].iter().fold(0f32, |m, v| m.max(v.abs())) * 1.1;
                for (pass, ap) in priors.passes::<D>(cfg, freq).into_iter().enumerate() {
                    let mut llr = metrics[if pass < 3 {
                        pass
                    } else if D::JTDX {
                        0
                    } else {
                        2
                    }];
                    let mut mask = [0i8; 174];
                    if ap != 0 {
                        priors.apply(
                            ap,
                            if D::JTDX { 0 } else { cfg.ncontest },
                            mag,
                            &mut llr,
                            &mut mask,
                        );
                    }
                    let Some(code) = D::fec(
                        &llr,
                        &mask,
                        cfg.ndepth >= 3,
                        (freq - cfg.nfqso as f32).abs() <= 50.,
                    ) else {
                        continue;
                    };
                    if code[..77].iter().all(|&v| v == 0) {
                        continue;
                    }
                    let bits = std::array::from_fn(|i| code[i] ^ RVEC[i]);
                    let Some(msg) = state.unpack(&bits, cfg) else {
                        if D::JTDX {
                            continue;
                        }
                        break 'segment;
                    };
                    let time = start as f32 / 666.67;
                    if cfg.ndepth != 1 {
                        subtract::subtract(&mut dd, &code, freq, time, &mut planner);
                    }
                    let snr = (10. * (peak - 1.).log10() - 14.8).max(-21.);
                    if !seen.insert(msg.clone()) {
                        break 'segment;
                    }
                    let Some(messages) = state.display(msg, &bits, ap, snr, cfg) else {
                        state.finish(count, sum);
                        return Ok(());
                    };
                    if messages.is_empty() {
                        continue;
                    }
                    let dt = time - 0.5;
                    count += 1;
                    sum += dt;
                    for msg in messages {
                        let provenance = if D::JTDX {
                            Source::Unknown
                        } else {
                            Source::from_wsjtx_pass(ap)
                        };
                        let decode = StreamDecodedMessage {
                            freq: freq.into(),
                            snr: snr.round().into(),
                            dt: dt.into(),
                            sync: sync.into(),
                            msg,
                            itone: [0; 79],
                        };
                        emit(Hit {
                            row: Row { decode, provenance },
                            code,
                        })?;
                    }
                    break 'segment;
                }
            }
        }
        if seen.len() == before {
            break;
        }
    }
    state.finish(count, sum);
    Ok(())
}
