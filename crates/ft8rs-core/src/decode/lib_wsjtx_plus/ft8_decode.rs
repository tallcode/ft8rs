//! WSJT-X-style FT8 regular decoder facade and outer pass control.
//!
//! Source mapping:
//! - `wsjtx/lib/ft8_decode.f90`

use crate::decode::decode174_91::N_LDPC;
use crate::decode::lib_wsjtx_plus::fft::four2a_r2c_packed;
use crate::HashCallBook;

#[path = "ft8/baseline.rs"]
mod baseline;
#[path = "ft8/ft8_a8d.rs"]
mod ft8_a8d;
#[path = "ft8/ft8_downsample.rs"]
mod ft8_downsample;
#[path = "ft8/ft8_params.rs"]
mod ft8_params;
#[path = "ft8/ft8apset.rs"]
mod ft8apset;
#[path = "ft8/ft8b.rs"]
mod ft8b;
#[path = "ft8/get_spectrum_baseline.rs"]
mod get_spectrum_baseline;
#[path = "ft8/sync8.rs"]
mod sync8;
#[path = "ft8/sync8d.rs"]
mod sync8d;
#[path = "ft8/twkfreq1.rs"]
mod twkfreq1;

use self::baseline::baseline;
pub(crate) use self::ft8_a8d::ft8_a8d_result;
pub(crate) use self::ft8_downsample::ft8_downsample_from_cx;
pub(crate) use self::ft8_params::{
    COSTAS_BLOCKS, COSTAS_SYMBOL_LEN, DOWNSAMPLE_BAUD, DOWNSAMPLE_DF, DT2, FS2, NFFT1, NFFT1_LONG,
    NFFT2, NHSYM, NMAX, NN, NP2, NSPS, NSTEP, PI_F32, SAMPLE_RATE, TAPER_SIZE, TWO_PI, TWO_PI_F32,
};
use self::ft8apset::ft8_ap_set;
use self::ft8apset::{M73, MCQ, MCQFD, MCQRU, MCQTEST, MCQWW, MRR73, MRRR};

pub(super) use self::ft8b::recover_rr73;
use self::ft8b::{cq_retry, cross_retry::adaptive, ft8b, retry_ft8b};
pub(super) use self::ft8b::{extract_symbol_spectrum, normalize_bmet};
use self::get_spectrum_baseline::get_spectrum_baseline;
use self::sync8::{sync8, sync8_with_peaks};
pub(crate) use self::sync8d::{
    build_costas_sync_templates, build_frequency_shift_sync_templates, sync8d, sync8d_twk,
};
pub(crate) use self::twkfreq1::twkfreq1;

const FINAL_RETRY_CANDIDATES: usize = 64;

#[derive(Clone)]
pub struct DecodedMessage {
    pub(super) ap_type: usize,
    pub freq: f64,
    pub dt: f64,
    pub snr: f64,
    pub msg: String,
    pub sync: f64,
    /// FT8 itone pattern for signal subtraction (79 tones)
    pub itone: Vec<i32>,
}

#[allow(non_snake_case)]
#[derive(Default)]
pub struct DecodeOptions {
    #[expect(
        dead_code,
        reason = "retained classic facade; internal plus harness uses staged calls"
    )]
    pub sample_rate: Option<usize>,
    pub nfa: Option<f64>,
    pub nfb: Option<f64>,
    pub syncmin: Option<f64>,
    pub ndepth: Option<usize>,
    pub ncand: Option<usize>,
    pub hashcallbook: Option<HashCallBook>,
    pub mycall: Option<String>,
    pub hiscall: Option<String>,
    pub nfqso: Option<f64>,
    pub nftx: Option<f64>,
    pub nQSOProgress: Option<usize>,
    pub ncontest: Option<usize>,
    pub napwid: Option<f64>,
    pub lft8apon: Option<bool>,
    pub lapcqonly: Option<bool>,
    pub nagain: Option<bool>,
    pub nzhsym: Option<usize>,
    /// Messages already decoded in an earlier progressive stage for the same
    /// slot. WSJT-X carries these in `allmessages`/`ndecodes` when nzhsym=50.
    pub initial_messages: Vec<String>,
    pub search_deadline: Option<std::time::Instant>,
}

#[derive(Clone)]
pub(super) struct Candidate {
    pub(super) freq: f64,
    pub(super) dt: f64,
    pub(super) sync: f64,
}

#[derive(Clone)]
pub(super) struct Ft8bResult {
    pub(super) msg: String,
    pub(super) ap_type: usize,
    pub(super) freq: f64,
    pub(super) dt: f64,
    pub(super) snr: f64,
    pub(super) itone: [i32; 79],
}

#[derive(Clone, Copy, Debug)]
pub(super) struct TimeSearchResult {
    pub(super) ibest: isize,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct FrequencySearchResult {
    pub(super) delfbest: f64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct TimeRefineResult {
    pub(super) ibest: isize,
}

#[derive(Clone)]
pub(super) struct Ft8bApOptions {
    pub(super) isolate_book: bool,
    pub(super) enabled: bool,
    pub(super) cq_only: bool,
    pub(super) nqso_progress: usize,
    pub(super) ncontest: usize,
    pub(super) nfqso: f64,
    pub(super) nftx: f64,
    pub(super) napwid: f64,
    pub(super) nzhsym: usize,
    pub(super) ap_set: Ft8ApSet,
    pub(super) mycall: Option<String>,
    pub(super) hiscall: Option<String>,
}

#[derive(Clone)]
pub(super) struct Ft8ApSet {
    pub(super) apsym: [i8; 58],
    pub(super) aph10: [i8; 10],
}

pub(super) struct DecodeWorkspace {
    pub(super) cd0_re: Vec<f64>,
    pub(super) cd0_im: Vec<f64>,
    pub(super) shift_re: Vec<f64>,
    pub(super) shift_im: Vec<f64>,
    pub(super) s8: Vec<f64>,
    pub(super) cs_re: Vec<f64>,
    pub(super) cs_im: Vec<f64>,
    pub(super) s2: Vec<f64>,
    pub(super) bmeta: Vec<f64>,
    pub(super) bmetb: Vec<f64>,
    pub(super) bmetc: Vec<f64>,
    pub(super) bmetd: Vec<f64>,
    pub(super) bmete: Vec<f64>,
    pub(super) llr: Vec<f64>,
    pub(super) apmask: Vec<i8>,
    pub(super) ss: Vec<f64>,
}

pub(super) fn create_decode_workspace() -> DecodeWorkspace {
    DecodeWorkspace {
        cd0_re: vec![0.0; NFFT2],
        cd0_im: vec![0.0; NFFT2],
        shift_re: vec![0.0; NFFT2],
        shift_im: vec![0.0; NFFT2],
        s8: vec![0.0; 8 * NN],
        cs_re: vec![0.0; 8 * NN],
        cs_im: vec![0.0; 8 * NN],
        s2: vec![0.0; 1 << 9],
        bmeta: vec![0.0; N_LDPC],
        bmetb: vec![0.0; N_LDPC],
        bmetc: vec![0.0; N_LDPC],
        bmetd: vec![0.0; N_LDPC],
        bmete: vec![0.0; N_LDPC],
        llr: vec![0.0; N_LDPC],
        apmask: vec![0; N_LDPC],
        ss: vec![0.0; 9],
    }
}

#[expect(
    dead_code,
    reason = "retained classic facade; internal plus harness uses staged calls"
)]
pub fn decode(samples: &[f32], options: DecodeOptions) -> Vec<DecodedMessage> {
    let t_start = std::time::Instant::now();
    let sample_rate = options.sample_rate.unwrap_or(SAMPLE_RATE);

    let dd = if sample_rate == SAMPLE_RATE {
        copy_samples_to_decode_window(samples)
    } else {
        resample(samples, sample_rate, SAMPLE_RATE, NMAX)
    };
    let t_dd = t_start.elapsed();
    let (msgs, _, _) = decode_from_f64(dd, options, t_dd, t_start, None, |_| Ok(()))
        .expect("infallible decode callback");
    msgs
}

/// Decode directly from f64 samples (used for cleaned residual after subtraction).
#[expect(
    dead_code,
    reason = "retained classic facade; internal plus harness uses staged calls"
)]
pub fn decode_f64(samples: &[f64], options: DecodeOptions) -> Vec<DecodedMessage> {
    let t_start = std::time::Instant::now();
    let len = samples.len().min(NMAX);
    let dd = samples[..len].to_vec();
    let t_dd = t_start.elapsed();
    let (msgs, _, _) = decode_from_f64(dd, options, t_dd, t_start, None, |_| Ok(()))
        .expect("infallible decode callback");
    msgs
}

type DecodeSearch = (Vec<DecodedMessage>, Vec<f64>, Vec<f64>);

/// Decode directly from f64 samples, publishing each accepted candidate.
pub(super) fn decode_f64_with_sbase_and_residual(
    samples: &[f64],
    options: DecodeOptions,
    retry: Option<&mut Option<FinalRetry>>,
    on_decode: impl FnMut(&DecodedMessage) -> Result<(), String>,
) -> Result<DecodeSearch, String> {
    let t_start = std::time::Instant::now();
    let len = samples.len().min(NMAX);
    let dd = samples[..len].to_vec();
    let t_dd = t_start.elapsed();
    decode_from_f64(dd, options, t_dd, t_start, retry, on_decode)
}

/// Decode returning both messages and the sbase noise baseline.
#[expect(
    dead_code,
    reason = "retained classic facade; internal plus harness uses staged calls"
)]
pub fn decode_with_sbase(
    samples: &[f32],
    options: DecodeOptions,
) -> (Vec<DecodedMessage>, Vec<f64>) {
    let t_start = std::time::Instant::now();
    let sample_rate = options.sample_rate.unwrap_or(SAMPLE_RATE);
    let dd = if sample_rate == SAMPLE_RATE {
        copy_samples_to_decode_window(samples)
    } else {
        resample(samples, sample_rate, SAMPLE_RATE, NMAX)
    };
    let t_dd = t_start.elapsed();
    let (msgs, sbase, _) = decode_from_f64(dd, options, t_dd, t_start, None, |_| Ok(()))
        .expect("infallible decode callback");
    (msgs, sbase)
}

fn decode_from_f64(
    mut dd: Vec<f64>,
    options: DecodeOptions,
    _t_dd: std::time::Duration,
    _t_start: std::time::Instant,
    mut retry: Option<&mut Option<FinalRetry>>,
    mut on_decode: impl FnMut(&DecodedMessage) -> Result<(), String>,
) -> Result<DecodeSearch, String> {
    // Truncate to NMAX (15s @ 12kHz = 180000 samples) matching WSJT-X NPTS
    if dd.len() > NMAX {
        dd.truncate(NMAX);
    }
    let nfa = options.nfa.unwrap_or(200.0);
    let nfb = options.nfb.unwrap_or(3000.0);
    let ndepth = options.ndepth.unwrap_or(3);
    let syncmin = options
        .syncmin
        .unwrap_or_else(|| default_outer_sync_min(ndepth));
    let ncand = options.ncand.unwrap_or(1000);
    let book = options.hashcallbook;
    let nfqso = options.nfqso.unwrap_or(0.0);
    let nagain = options.nagain.unwrap_or(false);
    let ncontest = options.ncontest.unwrap_or(0);
    let mycall = options.mycall.clone();
    let hiscall = options.hiscall.clone();
    let nzhsym = options.nzhsym.unwrap_or(50);
    let ap_options = Ft8bApOptions {
        isolate_book: false,
        enabled: options.lft8apon.unwrap_or(true),
        cq_only: options.lapcqonly.unwrap_or(false),
        nqso_progress: options.nQSOProgress.unwrap_or(0).min(5),
        ncontest,
        nfqso,
        nftx: options.nftx.unwrap_or(0.0),
        napwid: options.napwid.unwrap_or(50.0),
        nzhsym,
        ap_set: ft8_ap_set(mycall.as_deref(), hiscall.as_deref(), ncontest),
        mycall,
        hiscall,
    };
    let mut residual = dd.clone();

    let mut cx_re = vec![0.0; NFFT1_LONG];
    let mut cx_im = vec![0.0; NFFT1_LONG];

    let mut decoded: Vec<DecodedMessage> = Vec::new();
    let mut seen_messages: std::collections::HashSet<String> = options
        .initial_messages
        .iter()
        .map(|msg| normalize_message_key(msg))
        .collect();
    let mut ndecodes_total = seen_messages.len();
    let max_passes = if ndepth == 1 { 2 } else { 3 };

    // WSJT-X sync8 refreshes sbase for each pass on the current residual.
    let mut sbase: Vec<f64> = Vec::new();
    let within_budget = || {
        options
            .search_deadline
            .is_none_or(|deadline| std::time::Instant::now() < deadline)
    };
    'passes: for pass_idx in 0..max_passes {
        if !within_budget() {
            break;
        }
        if pass_idx == 2 && ndecodes_total == 0 {
            continue;
        }
        let pass_syncmin = syncmin;
        cx_re.fill(0.0);
        cx_im.fill(0.0);

        cx_re[..residual.len()].copy_from_slice(&residual);
        four2a_r2c_packed(&mut cx_re, &mut cx_im);

        let (ifa, ifb) = if nagain {
            (nfqso - 20.0, nfqso + 20.0)
        } else {
            (nfa, nfb)
        };

        let mut peaks = Vec::new();
        let keep_spectrum =
            retry.is_some() && (pass_idx == 2 || pass_idx == 1 && ndecodes_total == 0);
        let (candidates, pass_sbase) = sync8_with_peaks(
            &residual,
            ifa,
            ifb,
            pass_syncmin,
            nfqso,
            ncand,
            keep_spectrum.then_some(&mut peaks),
        );
        sbase = pass_sbase;

        // WSJT-X ft8_decode.f90: pass 1 uses imetric=1, passes 2/3 use imetric=2.
        let pass_imetric = if pass_idx == 0 { 1 } else { 2 };

        let mut cand_ws = create_decode_workspace();
        // Candidate decoding is sequential so each accepted signal updates the residual
        // before later candidates are evaluated.
        for cand in &candidates {
            if !within_budget() {
                break 'passes;
            }
            if let Some(r) = ft8b(
                &residual,
                &cx_re,
                &cx_im,
                cand.freq,
                cand.dt,
                &sbase,
                ndepth,
                pass_imetric,
                nagain,
                &ap_options,
                &book,
                None,
                &mut cand_ws,
            ) {
                let message_key = normalize_message_key(&r.msg);
                if seen_messages.insert(message_key) {
                    ndecodes_total += 1;
                    let message = DecodedMessage {
                        ap_type: r.ap_type,
                        freq: r.freq,
                        dt: r.dt - 0.5,
                        snr: r.snr,
                        msg: r.msg.clone(),
                        sync: cand.sync,
                        itone: r.itone.to_vec(),
                    };
                    on_decode(&message)?;
                    decoded.push(message);
                }
                crate::decode::lib_wsjtx_plus::subtractft8::subtract_ft8(
                    &mut residual,
                    &r.itone,
                    r.freq,
                    r.dt,
                );
            }
        }
        if keep_spectrum && (pass_idx == 2 || ndecodes_total == 0) {
            if let Some(retry) = retry.take() {
                let mut ap_options = ap_options.clone();
                let cq_ap = ap_options.enabled
                    && (ap_options.cq_only || matches!(ap_options.nqso_progress, 0 | 5));
                ap_options.enabled = false;
                *retry = Some(FinalRetry {
                    peaks,
                    cx_re,
                    cx_im,
                    ap_options,
                    book,
                    depth: ndepth,
                    limit: ncand.min(FINAL_RETRY_CANDIDATES),
                    cq_ap,
                });
                break;
            }
        }
    }

    Ok((decoded, sbase, residual))
}

pub(super) struct FinalRetry {
    peaks: Vec<Candidate>,
    cx_re: Vec<f64>,
    cx_im: Vec<f64>,
    ap_options: Ft8bApOptions,
    book: Option<HashCallBook>,
    depth: usize,
    limit: usize,
    cq_ap: bool,
}

pub(super) struct CqSpectrum(Vec<f64>, Vec<f64>);

impl FinalRetry {
    pub(super) fn recover_cq(
        self,
        previous: Option<&CqSpectrum>,
        sbase: &[f64],
        base: &[crate::StreamDecodedMessage],
        deadline: Option<std::time::Instant>,
        mut emit: impl FnMut(DecodedMessage) -> Result<(), String>,
    ) -> Result<Option<CqSpectrum>, String> {
        if !self.cq_ap {
            return Ok(None);
        }
        cq_retry::run(&self, previous, sbase, base, deadline, |row, sync| {
            emit(retry_message(row, sync))
        })?;
        Ok(Some(CqSpectrum(self.cx_re, self.cx_im)))
    }

    pub(super) fn sort_peaks(&mut self) {
        self.peaks.sort_by(|a, b| b.sync.total_cmp(&a.sync));
    }

    pub(super) fn recover_local<'a>(
        &'a self,
        sbase: &'a [f64],
        base: &[crate::StreamDecodedMessage],
        deadline: Option<std::time::Instant>,
    ) -> impl Iterator<Item = DecodedMessage> + 'a {
        let candidates: Vec<_> = self
            .peaks
            .iter()
            .filter(|p| !near_reported(p, base))
            .take(self.limit)
            .collect();
        let mut workspace = create_decode_workspace();
        candidates
            .into_iter()
            .take_while(move |_| {
                deadline.is_none_or(|deadline| std::time::Instant::now() < deadline)
            })
            .filter_map(move |candidate| {
                let row = retry_ft8b(
                    &self.cx_re,
                    &self.cx_im,
                    candidate,
                    sbase,
                    self.depth,
                    &self.ap_options,
                    &self.book,
                    &mut workspace,
                )?;
                Some(retry_message(row, candidate.sync))
            })
    }

    pub(super) fn recover_adaptive(
        &self,
        sbase: &[f64],
        base: &[crate::StreamDecodedMessage],
        deadline: Option<std::time::Instant>,
        mut emit: impl FnMut(DecodedMessage) -> Result<(), String>,
    ) -> Result<(), String> {
        let candidates: Vec<_> = self
            .peaks
            .iter()
            .enumerate()
            .filter(|(_, p)| !near_reported(p, base))
            .collect();
        let tone_span = 7.0 * f64::from(DOWNSAMPLE_BAUD);
        let symbol_time = 1.0 / f64::from(DOWNSAMPLE_BAUD);
        let mut overlap: Vec<_> = candidates
            .iter()
            .filter_map(|&(index, p)| {
                let score = base
                    .iter()
                    .filter(|r| r.itone.iter().any(|&t| t != 0))
                    .map(|r| {
                        let spectral = (1.0 - (r.freq - p.freq).abs() / tone_span).max(0.0);
                        let temporal = 1.0 / (1.0 + (r.dt - p.dt).abs() / symbol_time);
                        spectral * temporal * 10f64.powf(r.snr / 20.0)
                    })
                    .fold(0.0, f64::max);
                (score > 0.0).then_some((score, (index, p)))
            })
            .collect();
        overlap.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut primary = candidates.into_iter();
        let mut overlap = overlap.into_iter().map(|(_, entry)| entry);
        let mut selected = Vec::with_capacity(self.limit);
        let mut seen = std::collections::HashSet::new();
        while selected.len() < self.limit {
            let mut picked = false;
            for from_overlap in [false, true] {
                let unselected = |(index, _): &(usize, &Candidate)| !seen.contains(index);
                let next = if from_overlap {
                    overlap.find(unselected)
                } else {
                    primary.find(unselected)
                };
                if let Some((index, p)) = next {
                    seen.insert(index);
                    selected.push(p);
                    picked = true;
                }
                if selected.len() == self.limit {
                    break;
                }
            }
            if !picked {
                break;
            }
        }
        let mut ap = self.ap_options.clone();
        ap.isolate_book = true;
        adaptive::run(
            (&self.cx_re, &self.cx_im),
            &selected,
            sbase,
            self.depth,
            &ap,
            &self.book,
            base,
            deadline,
            |row, sync| emit(retry_message(row, sync)),
        )
    }
}

fn near_reported(candidate: &Candidate, base: &[crate::StreamDecodedMessage]) -> bool {
    base.iter()
        .any(|b| (b.freq - candidate.freq).abs() <= 4.0 && (b.dt - candidate.dt).abs() <= 0.12)
}

fn retry_message(row: Ft8bResult, sync: f64) -> DecodedMessage {
    DecodedMessage {
        ap_type: row.ap_type,
        freq: row.freq,
        dt: row.dt - 0.5,
        snr: row.snr,
        sync,
        msg: row.msg,
        itone: row.itone.to_vec(),
    }
}

fn default_outer_sync_min(depth: usize) -> f64 {
    if depth <= 2 {
        2.1
    } else {
        1.3
    }
}

fn normalize_message_key(msg: &str) -> String {
    msg.split_whitespace()
        .map(|w| w.to_uppercase())
        .collect::<Vec<_>>()
        .join(" ")
}

#[expect(
    dead_code,
    reason = "retained classic facade; internal plus harness uses staged calls"
)]
fn copy_samples_to_decode_window(samples: &[f32]) -> Vec<f64> {
    let len = samples.len().min(NMAX);
    samples[..len].iter().map(|&x| x as f64).collect()
}

#[expect(
    dead_code,
    reason = "retained classic facade; internal plus harness uses staged calls"
)]
fn resample(input: &[f32], from_rate: usize, to_rate: usize, out_len: usize) -> Vec<f64> {
    let ratio = from_rate as f64 / to_rate as f64;
    (0..out_len)
        .map(|i| {
            let src_idx = i as f64 * ratio;
            let lo = src_idx.floor() as usize;
            let frac = src_idx - lo as f64;
            let v0 = if lo < input.len() {
                input[lo] as f64
            } else {
                0.0
            };
            let v1 = if lo + 1 < input.len() {
                input[lo + 1] as f64
            } else {
                0.0
            };
            v0 * (1.0 - frac) + v1 * frac
        })
        .collect()
}

fn nint_wsjtx_f32(x: f64) -> isize {
    (x as f32).round() as isize
}

fn nint_wsjtx_real(x: f32) -> isize {
    x.round() as isize
}

#[cfg(test)]
mod tests {
    use super::ft8b::{apply_wsjt_ap_mask, is_acceptable_unpacked_message};
    use super::sync8::finalize_sync8_candidates;
    use super::*;

    #[test]
    fn default_outer_sync_min_matches_wsjtx_depth_gate() {
        assert_eq!(default_outer_sync_min(1), 2.1);
        assert_eq!(default_outer_sync_min(2), 2.1);
        assert_eq!(default_outer_sync_min(3), 1.3);
    }

    #[test]
    fn sync8_candidate_order_matches_wsjtx_priority_rules() {
        let mut candidate0 = vec![
            Candidate {
                freq: 100.0,
                dt: 0.00,
                sync: 4.5,
            },
            Candidate {
                freq: 102.5,
                dt: 0.02,
                sync: 5.0,
            },
            Candidate {
                freq: 210.0,
                dt: -0.01,
                sync: 6.0,
            },
            Candidate {
                freq: 300.0,
                dt: 0.10,
                sync: 8.0,
            },
            Candidate {
                freq: 400.0,
                dt: 0.20,
                sync: 3.0,
            },
        ];

        let ordered = finalize_sync8_candidates(&mut candidate0, 4.0, 212.0, 3);

        assert_eq!(ordered.len(), 3);
        assert_eq!(ordered[0].freq, 210.0);
        assert_eq!(ordered[1].freq, 300.0);
        assert_eq!(ordered[2].freq, 102.5);
    }

    #[test]
    fn non_contest_quirk_gate_matches_wsjtx() {
        assert!(is_acceptable_unpacked_message(
            "CQ 001 IZ7MMG 549 2025",
            3,
            0
        ));
        assert!(!is_acceptable_unpacked_message(
            "TU; K1ABC W9XYZ 549 CA",
            3,
            0
        ));
        assert!(!is_acceptable_unpacked_message("K1ABC/R W9XYZ 73", 1, 0));
    }

    fn test_ap_options() -> Ft8bApOptions {
        Ft8bApOptions {
            isolate_book: false,
            enabled: true,
            cq_only: false,
            nqso_progress: 0,
            ncontest: 0,
            nfqso: 1500.0,
            nftx: 1500.0,
            napwid: 100.0,
            nzhsym: 50,
            ap_set: Ft8ApSet {
                apsym: [1; 58],
                aph10: [1; 10],
            },
            mycall: Some("K1ABC".to_string()),
            hiscall: Some("W9XYZ".to_string()),
        }
    }

    fn assert_ap_sign(workspace: &DecodeWorkspace, idx_1based: usize, sign: i8, apmag: f64) {
        let idx = idx_1based - 1;
        assert_eq!(workspace.apmask[idx], 1, "AP mask bit {idx_1based}");
        assert_eq!(
            workspace.llr[idx],
            if sign > 0 { apmag } else { -apmag },
            "AP LLR bit {idx_1based}"
        );
    }

    #[test]
    fn cq_ap_mask_matches_wsjtx_bit_positions() {
        let ap = test_ap_options();
        let apmag = 7.0;
        let mut workspace = create_decode_workspace();

        assert!(apply_wsjt_ap_mask(&mut workspace, &ap, 1, apmag, 1500.0));

        for (offset, bit) in MCQ.iter().enumerate() {
            let sign = if *bit == 0 { -1 } else { 1 };
            assert_ap_sign(&workspace, offset + 1, sign, apmag);
        }
        assert_ap_sign(&workspace, 75, -1, apmag);
        assert_ap_sign(&workspace, 76, -1, apmag);
        assert_ap_sign(&workspace, 77, 1, apmag);

        let masked = workspace.apmask.iter().filter(|&&bit| bit == 1).count();
        assert_eq!(masked, 32);
    }

    #[test]
    fn standard_ap_masks_match_wsjtx_mycall_and_dxcall_positions() {
        let ap = test_ap_options();
        let apmag = 6.0;

        let mut mycall_workspace = create_decode_workspace();
        assert!(apply_wsjt_ap_mask(
            &mut mycall_workspace,
            &ap,
            2,
            apmag,
            1500.0
        ));
        for idx in 1..=29 {
            assert_ap_sign(&mycall_workspace, idx, 1, apmag);
        }
        assert_ap_sign(&mycall_workspace, 75, -1, apmag);
        assert_ap_sign(&mycall_workspace, 76, -1, apmag);
        assert_ap_sign(&mycall_workspace, 77, 1, apmag);
        let masked = mycall_workspace
            .apmask
            .iter()
            .filter(|&&bit| bit == 1)
            .count();
        assert_eq!(masked, 32);

        let mut dxcall_workspace = create_decode_workspace();
        assert!(apply_wsjt_ap_mask(
            &mut dxcall_workspace,
            &ap,
            3,
            apmag,
            1500.0
        ));
        for idx in 1..=58 {
            assert_ap_sign(&dxcall_workspace, idx, 1, apmag);
        }
        assert_ap_sign(&dxcall_workspace, 75, -1, apmag);
        assert_ap_sign(&dxcall_workspace, 76, -1, apmag);
        assert_ap_sign(&dxcall_workspace, 77, 1, apmag);
        let masked = dxcall_workspace
            .apmask
            .iter()
            .filter(|&&bit| bit == 1)
            .count();
        assert_eq!(masked, 61);
    }

    #[test]
    fn tail_ap_masks_match_wsjtx_rrr_73_rr73_bits() {
        for (iaptype, tail) in [(4, MRRR), (5, M73), (6, MRR73)] {
            let ap = test_ap_options();
            let apmag = 5.5;
            let mut workspace = create_decode_workspace();

            assert!(apply_wsjt_ap_mask(
                &mut workspace,
                &ap,
                iaptype,
                apmag,
                1500.0
            ));

            for idx in 1..=58 {
                assert_ap_sign(&workspace, idx, 1, apmag);
            }
            for (offset, bit) in tail.iter().enumerate() {
                let sign = if *bit == 0 { -1 } else { 1 };
                assert_ap_sign(&workspace, 59 + offset, sign, apmag);
            }
            let masked = workspace.apmask.iter().filter(|&&bit| bit == 1).count();
            assert_eq!(masked, 77);
        }
    }

    #[test]
    fn ap_mask_gates_match_wsjtx_contest_and_call_requirements() {
        let apmag = 4.0;

        let mut fox_contest = test_ap_options();
        fox_contest.ncontest = 6;
        let mut workspace = create_decode_workspace();
        assert!(!apply_wsjt_ap_mask(
            &mut workspace,
            &fox_contest,
            1,
            apmag,
            1500.0
        ));
        assert!(workspace.apmask.iter().all(|&bit| bit == 0));

        let mut field_day = test_ap_options();
        field_day.ncontest = 7;
        let mut workspace = create_decode_workspace();
        assert!(!apply_wsjt_ap_mask(
            &mut workspace,
            &field_day,
            1,
            apmag,
            951.0
        ));
        assert!(workspace.apmask.iter().all(|&bit| bit == 0));

        let mut missing_dx = test_ap_options();
        missing_dx.ap_set.apsym[29] = 99;
        let mut workspace = create_decode_workspace();
        assert!(!apply_wsjt_ap_mask(
            &mut workspace,
            &missing_dx,
            3,
            apmag,
            1500.0
        ));
        assert!(workspace.apmask.iter().all(|&bit| bit == 0));
    }

    #[test]
    fn ap_mask_matrix_covers_wsjtx_contest_iaptype_shape() {
        let cases = [
            (0, 1, Some(32)),
            (0, 2, Some(32)),
            (0, 3, Some(61)),
            (0, 4, Some(77)),
            (0, 5, Some(77)),
            (0, 6, Some(77)),
            (1, 1, Some(32)),
            (1, 2, Some(32)),
            (1, 3, Some(61)),
            (1, 4, Some(77)),
            (1, 5, Some(77)),
            (1, 6, Some(77)),
            (2, 1, Some(32)),
            (2, 2, Some(34)),
            (2, 3, Some(61)),
            (2, 4, Some(77)),
            (2, 5, Some(77)),
            (2, 6, Some(77)),
            (3, 1, Some(32)),
            (3, 2, Some(31)),
            (3, 3, Some(62)),
            (3, 4, Some(77)),
            (3, 5, Some(77)),
            (3, 6, Some(77)),
            (4, 1, Some(32)),
            (4, 2, Some(31)),
            (4, 3, Some(59)),
            (4, 4, Some(77)),
            (4, 5, Some(77)),
            (4, 6, Some(77)),
            (5, 1, Some(32)),
            (5, 2, Some(32)),
            (5, 3, Some(61)),
            (5, 4, Some(77)),
            (5, 5, Some(77)),
            (5, 6, Some(77)),
            (6, 1, None),
            (6, 2, None),
            (6, 3, None),
            (6, 4, None),
            (6, 5, None),
            (6, 6, None),
            (7, 1, Some(32)),
            (7, 2, Some(44)),
            (7, 3, Some(61)),
            (7, 4, Some(44)),
            (7, 5, None),
            (7, 6, Some(77)),
            (8, 1, Some(32)),
            (8, 2, Some(32)),
            (8, 3, Some(61)),
            (8, 4, Some(77)),
            (8, 5, Some(77)),
            (8, 6, Some(77)),
        ];

        for (ncontest, iaptype, expected_count) in cases {
            let mut ap = test_ap_options();
            ap.ncontest = ncontest;
            let mut workspace = create_decode_workspace();
            let f1 = if ncontest == 7 { 900.0 } else { 1500.0 };
            let accepted = apply_wsjt_ap_mask(&mut workspace, &ap, iaptype, 3.0, f1);
            assert_eq!(
                accepted,
                expected_count.is_some(),
                "ncontest={ncontest} iaptype={iaptype}"
            );
            let count = workspace.apmask.iter().filter(|&&bit| bit == 1).count();
            assert_eq!(
                count,
                expected_count.unwrap_or(0),
                "ncontest={ncontest} iaptype={iaptype}"
            );
        }
    }
}

#[path = "../experiment/engine/native/plus/mod.rs"]
pub(crate) mod b24;
#[path = "../experiment/engine/receiver/plus/align.rs"]
pub(crate) mod lab;
#[cfg(any(test, feature = "receiver-lab"))]
include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/decode/experiment/engine/hybrid/state/cq.rs"
));
