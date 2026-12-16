//! Fine-frequency RR73 recovery.
use super::{
    compute_nsync, extract_soft_symbols, ft8_downsample, normalize_bmet, DecodeWorkspace, COSTAS,
    GRAY_MAP, NN, N_LDPC,
};

fn probe_pilot_likelihoods(workspace: &DecodeWorkspace) -> [Vec<f64>; 4] {
    use rustfft::num_complex::Complex;
    let symbol = |tone: usize, k: usize| {
        Complex::new(
            workspace.cs_re[tone * NN + k],
            workspace.cs_im[tone * NN + k],
        )
    };
    let data_positions = (7..36).chain(43..72);
    let noise: [f64; 8] = std::array::from_fn(|tone| {
        let mut powers: Vec<_> = data_positions
            .clone()
            .map(|k| symbol(tone, k).norm_sqr())
            .collect();
        powers.sort_by(f64::total_cmp);
        powers[powers.len() / 2].max(f64::MIN_POSITIVE)
    });
    let pilots = [0, 36, 72].map(|offset| {
        COSTAS
            .iter()
            .enumerate()
            .map(|(k, &tone)| symbol(tone as usize, offset + k))
            .sum::<Complex<f64>>()
            / 7.0
    });
    let mut metrics: [Vec<f64>; 4] = std::array::from_fn(|_| Vec::with_capacity(N_LDPC));
    for k in data_positions {
        let group = usize::from(k >= 43);
        let frac = (k - group * 36 - 3) as f64 / 36.0;
        let anchor = pilots[group] * (1.0 - frac) + pilots[group + 1] * frac;
        let scores: [[f64; 8]; 4] = std::array::from_fn(|metric| {
            std::array::from_fn(|t| {
                let tone = GRAY_MAP[t] as usize;
                let bin = symbol(tone, k);
                match metric {
                    0 => bin.norm_sqr() / noise[tone],
                    1 => (bin * anchor.conj()).re / noise[tone],
                    2 => (bin * anchor.conj()).re,
                    _ => (bin.norm_sqr() + 2.0 * (bin * anchor.conj()).re) / noise[tone],
                }
            })
        });
        for (metric, scores) in metrics.iter_mut().zip(scores) {
            for mask in [4, 2, 1] {
                let one = scores
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| i & mask != 0)
                    .map(|(_, &v)| v)
                    .fold(f64::NEG_INFINITY, f64::max);
                let zero = scores
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| i & mask == 0)
                    .map(|(_, &v)| v)
                    .fold(f64::NEG_INFINITY, f64::max);
                metric.push(one - zero);
            }
        }
    }
    for metric in &mut metrics {
        normalize_bmet(metric);
        for v in metric {
            *v = (2.83f32 * *v as f32) as f64;
        }
    }
    metrics
}

/// Recover one current RR73 from the final residual of an incomplete-call Plus session.
/// Candidates come from the standard Costas search and FEC is unmasked.
pub(in crate::decode::lib_wsjtx_plus) fn recover_rr73(
    audio: &[f64],
    focus: f64,
    band: std::ops::RangeInclusive<f64>,
    target: &str,
    slot_deadline: Option<std::time::Instant>,
    mut on_trial: impl FnMut(),
) -> Option<crate::stream::session::StreamDecodedMessage> {
    use super::super::{create_decode_workspace, sync8, DT2, NFFT1_LONG};
    use super::{
        compute_snr, find_best_frequency_shift, find_best_time_offset, refine_time_offset,
        spectrum_noise_power,
    };
    use crate::decode::genft8::get_ft8_tones_from_codeword;
    use crate::decode::lib_wsjtx_plus::{decode174_91::decode174_91, fft::four2a_r2c_packed};
    use crate::decode::packjt77::{is_stdcall, unpack77};
    use crate::stream::session::StreamDecodedMessage;
    use std::time::{Duration, Instant};

    let lo = (focus - 12.5).max(*band.start()).max(3.125);
    let hi = (focus + 12.5).min(*band.end()).min(5000.0);
    if !focus.is_finite() || lo + 6.25 > hi || !is_stdcall(target) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(125);
    let deadline = slot_deadline.map_or(deadline, |slot| slot.min(deadline));
    let (candidates, sbase) = sync8(audio, lo, hi, 1.5, focus, 8);
    if candidates.is_empty() || Instant::now() >= deadline {
        return None;
    }
    let mut cx_re = vec![0.0; NFFT1_LONG];
    let mut cx_im = vec![0.0; NFFT1_LONG];
    cx_re[..audio.len()].copy_from_slice(audio);
    four2a_r2c_packed(&mut cx_re, &mut cx_im);
    let mut workspace = create_decode_workspace();

    for candidate in candidates
        .into_iter()
        .filter(|c| (c.freq - focus).abs() <= 7.0)
        .take(2)
    {
        ft8_downsample(&cx_re, &cx_im, candidate.freq, &mut workspace);
        let time = find_best_time_offset(&workspace.cd0_re, &workspace.cd0_im, candidate.dt).ibest;
        let shift = find_best_frequency_shift(&workspace.cd0_re, &workspace.cd0_im, time);
        let freq = candidate.freq + shift.delfbest;
        ft8_downsample(&cx_re, &cx_im, freq, &mut workspace);
        let time = refine_time_offset(
            &workspace.cd0_re,
            &workspace.cd0_im,
            time,
            &mut workspace.ss,
        )
        .ibest;
        for offset in [0.0625, -0.0625, 0.125, -0.125] {
            let f = freq + offset;
            if !band.contains(&f) {
                continue;
            }
            ft8_downsample(&cx_re, &cx_im, f, &mut workspace);
            for dt in [0, -1, 1, -3, 3] {
                if Instant::now() >= deadline {
                    return None;
                }
                extract_soft_symbols(time + dt, &mut workspace);
                if compute_nsync(&workspace.s8) < 14 {
                    continue;
                }
                let [_, whitened, coherent, _] = probe_pilot_likelihoods(&workspace);
                for llr in [coherent, whitened] {
                    if Instant::now() >= deadline {
                        return None;
                    }
                    on_trial();
                    let Some(result) = decode174_91(&llr, &[0; N_LDPC], 3) else {
                        continue;
                    };
                    if result.nharderrors > 36 {
                        continue;
                    }
                    let bits = &result.message91[..77];
                    // Type 1/2 standard message with the current RR73 wire
                    // field. The call is checked only after FEC and unpacking.
                    let field = bits[59..74]
                        .iter()
                        .fold(0u16, |a, &b| (a << 1) | u16::from(b));
                    if field != 32403
                        || bits[58] != 0
                        || !matches!(&bits[74..], [0, 0, 1] | [0, 1, 0])
                    {
                        continue;
                    }
                    let Some(msg) = unpack77(bits, None) else {
                        continue;
                    };
                    let mut fields = msg.split_whitespace();
                    let (Some(other), Some(sender), Some("RR73"), None) =
                        (fields.next(), fields.next(), fields.next(), fields.next())
                    else {
                        continue;
                    };
                    if !sender.eq_ignore_ascii_case(target) || !is_stdcall(other) {
                        continue;
                    }
                    let itone = get_ft8_tones_from_codeword(&result.cw);
                    let tones = itone.map(|tone| tone as u8);
                    let xbase = spectrum_noise_power(&sbase, f)?;
                    let (_, snr) = compute_snr(&workspace.s8, &tones, xbase);
                    return Some(StreamDecodedMessage {
                        freq: f,
                        dt: (time + dt - 1) as f64 * DT2 - 0.5,
                        msg,
                        snr: snr.max(-25.0),
                        sync: candidate.sync,
                        itone,
                    });
                }
            }
        }
    }
    None
}
