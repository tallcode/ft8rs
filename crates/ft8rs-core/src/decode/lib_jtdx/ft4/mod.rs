//! JTDX lib/ft4_decode.f90, lib/ft4 and decoder.f90 (FT4 receive branch).
use crate::decode::{
    ft4::Native,
    lib_jtdx::{
        chkfalse8::{chkfalse8, FilterContext},
        chkflscall::chkflscall,
        delbraces::delbraces,
        ft8v2::{bpdecode174_91::bpdecode174_91, osd174_91::osd174_91, packjt77},
        msgparser::msgparser,
    },
};
use crate::StreamDecodeConfig as Config;
use rustfft::{num_complex::Complex32 as C, FftPlanner};
use std::f32::consts::{PI, TAU};

#[derive(Default)]
pub(crate) struct Jtdx {
    pub book: packjt77::HashCallBook,
    pub avexdt: f32,
}

impl Native for Jtdx {
    const JTDX: bool = true;
    const N: usize = 73728;
    const FFT: usize = 2560;
    const RADIUS: usize = 8;
    const MIN_HZ: f32 = f32::NEG_INFINITY;
    const MIN_PEAK: f32 = 1.2;
    const LIMIT: usize = 100;
    fn prepare(&self, dd: &mut [f32], cfg: &Config, planner: &mut FftPlanner<f32>) {
        if !cfg.nagcc {
            return;
        }
        // agccft4 uses PCM16 amplitudes for the level estimators.
        let fft = planner.plan_fft_forward(8192);
        for (start, end) in [(0, 8192), (64384, 73728)] {
            let mut x: Vec<_> = dd[start..start + 8192]
                .iter()
                .enumerate()
                .map(|(k, v)| {
                    C::new(
                        (7e-4 * 32768.) * (TAU * (k + 3) as f32 / 16384.).sin() * v,
                        0.,
                    )
                })
                .collect();
            fft.process(&mut x);
            let mut bins: Vec<_> = x[1..=3413].iter().map(|z| z.norm().sqrt()).collect();
            let median = *bins.select_nth_unstable_by(1706, f32::total_cmp).1;
            if median > 1e-6 {
                for v in &mut dd[start..end] {
                    *v /= median;
                }
            }
        }
    }
    fn limits(low: f32, high: f32, df: f32) -> (usize, usize) {
        (
            low.round().max(1.) as usize,
            high.round().min((4910. / df).round()) as usize,
        )
    }
    fn window() -> Vec<f32> {
        (1..=256)
            .map(|i| ((1. + (PI * i as f32 / 256.).cos()) / 2.).sqrt())
            .collect()
    }
    fn frame(dd: &[f32], step: usize, steps: usize, window: &[f32], out: &mut [C]) {
        let k = step * 576;
        for (i, x) in out.iter_mut().enumerate() {
            let v = match i {
                0..128 if step == 0 => 0.,
                0..128 => dd[k + i - 128] * window[i],
                128..2432 => dd[k + i - 128],
                _ if step == steps - 1 => 0.,
                _ => dd[k + i - 128] * window[i - 2304],
            };
            *x = C::new(v * (1. / 300.), 0.);
        }
    }
    fn weight_edges(x: &mut [C]) {
        x[0] *= 1.9;
        *x.last_mut().unwrap() *= 1.9;
    }
    fn ranges(&self, swl: bool) -> [(i32, i32); 3] {
        if self.avexdt.abs() < 1e-6 {
            if swl {
                [(179, 823), (824, 1467), (-467, 178)]
            } else {
                [(194, 730), (731, 1266), (-344, 193)]
            }
        } else {
            let b = ((0.5 + self.avexdt) * 666.67 - 667.) as i32;
            let w = if swl { 623 } else { 490 };
            [
                (b + w + 1, b + 2 * w),
                (b + 2 * w + 1, b + 3 * w),
                (b, b + w),
            ]
        }
    }
    fn sigma(_: &[f32], mean_square: f32) -> f32 {
        mean_square.sqrt()
    }
    fn pack(msg: &str) -> Option<[u8; 77]> {
        let bits = packjt77::pack77(msg);
        if bits.get(74..)? != [0, 0, 1] || packjt77::unpack77(&bits, None)? != msg {
            return None;
        }
        bits.try_into().ok()
    }
    fn fec(llr: &[f32; 174], mask: &[i8; 174], deep: bool, _: bool) -> Option<[u8; 174]> {
        // osd4_174_91 uses the depth-3 (1,1,1,40,12,14) search.
        bpdecode174_91(llr, mask, 40)
            .or_else(|| if deep { osd174_91(llr, mask, 3) } else { None })
            .filter(|r| {
                r.nharderror >= 0
                    && crate::decode::lib_jtdx::ft8v2::chkcrc14a::chkcrc14a(&r.cw[..91])
            })
            .map(|r| r.cw)
    }
    fn unpack(&self, bits: &[u8; 77], cfg: &Config) -> Option<String> {
        let msg = packjt77::unpack77_with_context(
            bits,
            packjt77::UnpackContext::with_calls(
                Some(&self.book),
                cfg.mycall.as_deref(),
                cfg.hiscall.as_deref(),
            ),
        )?;
        // JTDX removes resolved brackets before checking duplicates.
        Some(if bits[71..].iter().any(|&b| b != 0) && msg.contains('<') {
            delbraces(&msg)
        } else {
            msg
        })
    }
    fn display(
        &self,
        msg: String,
        bits: &[u8; 77],
        ap: usize,
        snr: f32,
        cfg: &Config,
    ) -> Option<Vec<String>> {
        let field = |k: usize| {
            bits[k..k + 3]
                .iter()
                .fold(0usize, |v, b| 2 * v + *b as usize)
        };
        let (i, n) = (field(74), field(71));
        let words: Vec<_> = msg.split_whitespace().collect();
        if i == 3
            && matches!(n, 3 | 4)
            && msg.starts_with("TU; ")
            && snr.round() < -15.
            && words.len() >= 3
            && chkflscall(words[1], words[2])
        {
            return Some(vec![]);
        }
        if ap == 1 && snr < -15. {
            let context = FilterContext {
                mycall: cfg.mycall.clone().unwrap_or_default(),
                hiscall: cfg.hiscall.clone().unwrap_or_default(),
                hisgrid4: cfg.hisgrid.clone().unwrap_or_default(),
                xsnr: snr,
                ..Default::default()
            };
            if !chkfalse8(&msg, "", i, n, 1, false, false, &context) {
                return Some(vec![]);
            }
        }
        if matches!(i, 1 | 2) && words.get(2) == Some(&"R") {
            let a = if Some(words[0]) == cfg.mycall.as_deref() {
                "CQ"
            } else {
                words[0].trim_end_matches("/R")
            };
            if chkflscall(
                a,
                words[1].trim_end_matches(if i == 1 { "/R" } else { "/P" }),
            ) {
                // The upstream R-grid false-call check returns from decode.
                return None;
            }
        }
        let short = |s: &str| s.chars().take(26).collect();
        if (i, n) == (0, 1) {
            if let Some((a, b)) = msgparser(&format!("{msg:37}")) {
                return Some(vec![short(&a), short(&b)]);
            }
        }
        Some(vec![short(&msg)])
    }
    fn finish(&mut self, count: usize, sum: f32) {
        let weight = match count {
            0 | 1 => return,
            2 => 0.5,
            3 => 0.65,
            4 => 0.75,
            5 => 0.9,
            _ => 1.,
        };
        self.avexdt = ((2. - weight) * self.avexdt + weight * sum / count as f32) / 2.;
    }
}
