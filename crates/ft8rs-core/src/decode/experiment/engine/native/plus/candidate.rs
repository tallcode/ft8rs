//! B24 Plus candidate scheduler, private child of lib_wsjtx_plus::ft8_decode::ft8b.
//! Reference contracts: WSJT-X d89fe30c lib/ft8/ft8b.f90, ft8rs 7271a73
//! lib_wsjtx_plus/ft8/ft8b.rs (align_candidate, prepare_metrics,
//! try_decode_passes, decode_metrics). Reuse the existing DSP, AP masks,
//! BP/OSD, payload acceptance and SNR kernels without a second ft8b run.
use super::*;
#[cfg(any(test, feature = "receiver-lab"))]
use crate::native::fec::{self, PlusFec};
use crate::native::{Lane, Stage};
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::{json, Value};

#[path = "pre_ap.rs"]
mod pre_ap;
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use pre_ap::replay_bare;

/// An attempt names one of the five native soft metrics and an optional
/// protocol mask. The sequence must be exhausted in order, until first hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Attempt {
    metric: usize,
    ap: usize,
}
fn masks(ap: &Ft8bApOptions) -> &'static [usize] {
    if ap.nzhsym < 50 || ap.ncontest == 6 || (!ap.enabled && ap.ncontest != 7) {
        return &[];
    }
    if ap.cq_only {
        return &[1];
    }
    match ap.nqso_progress {
        0 => &[1, 2],
        1 | 2 => &[2, 3],
        3 | 4 => &[3, 4, 5, 6],
        5 => &[3, 1, 2],
        _ => unreachable!("invalid native QSO progress"),
    }
}
fn attempts(ap: &Ft8bApOptions) -> impl Iterator<Item = Attempt> {
    let blind = (1..=5).map(|metric| Attempt { metric, ap: 0 });
    let assisted = masks(ap)
        .iter()
        .flat_map(|&ap| [Attempt { metric: 1, ap }, Attempt { metric: 3, ap }]);
    blind.chain(assisted)
}

impl Attempt {
    fn prepare(self, w: &mut DecodeWorkspace) {
        let bits = match self.metric {
            1 => &w.bmeta,
            2 => &w.bmetb,
            3 => &w.bmetc,
            4 => &w.bmetd,
            5 => &w.bmete,
            _ => unreachable!("unknown native bit metric"),
        };
        for (out, &v) in w.llr.iter_mut().zip(bits) {
            *out = f64::from(2.83_f32 * (v as f32));
        }
        w.apmask.fill(0);
    }

    fn overlay(self, w: &mut DecodeWorkspace, ap: &Ft8bApOptions, hz: f64) -> bool {
        let peak = w.llr.iter().fold(0f32, |max, v| max.max(v.abs() as f32));
        pre_ap::apply(w, ap, self.ap, f64::from(peak * 1.1_f32), hz)
    }

    fn decode(
        self,
        lane: &Lane,
        trial_id: usize,
        w: &DecodeWorkspace,
        maxosd: isize,
    ) -> Option<DecodeResult> {
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&trial_id,);
        let llr = w.llr.as_slice().try_into().expect("Plus 174 LLR");
        let mask = w.apmask.as_slice().try_into().expect("Plus 174 mask");
        #[cfg(any(test, feature = "receiver-lab"))]
        let forced = crate::intervention::plus(
            *lane,
            trial_id,
            crate::intervention::Detail::Plus {
                metric: self.metric,
                ap: self.ap,
            },
            maxosd,
            llr,
            mask,
        );
        #[cfg(any(test, feature = "receiver-lab"))]
        let backend = forced.unwrap_or_else(|| lane.plus_fec());
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let backend = lane.plus_fec();
        let (decoded, reused) = lane.run(Stage::Fec, || {
            #[cfg(any(test, feature = "receiver-lab"))]
            if forced.is_some() {
                return (backend.solve(llr, mask, maxosd), false);
            }
            backend.live(llr, mask, maxosd)
        });
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&reused,);
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            let implementation = if forced.is_some() {
                backend.implementation()
            } else {
                backend.selected()
            };
            let actual = match implementation {
                "jtdx.channel.f64_to_f32.v1" => PlusFec::Jtdx,
                "plus.bp_osd.f64.v1" => PlusFec::Plus,
                _ => backend,
            };
            let (pass, band, rank) = lane.position();
            let positions: Vec<_> = w
                .apmask
                .iter()
                .enumerate()
                .filter_map(|(i, &v)| (v != 0).then_some(i))
                .collect();
            #[cfg(any(test, feature = "receiver-lab"))]
            crate::capture::f64s(
                "native_plus_fec",
                &w.llr,
                json!({
                    "lane":lane.label(),"pass":pass,"band":band,"rank":rank,
                    "phase":lane.phase(),"trial_id":trial_id,"fec":actual,"implementation":implementation,"preferred":lane.plus_fec(),"forced":forced.is_some(),
                    "reused":reused,"status":if decoded.is_some(){"codeword"}else{"no_word"},
                    "metric":self.metric,"ap":self.ap,"mask":positions,"maxosd":maxosd,
                    "word":decoded.as_ref().map(|r|&r.cw),"hard":decoded.as_ref().map(|r|r.nharderrors)
                }),
            );
        }
        decoded
    }
}

/// Independent read-only FEC input. No payload, hash table, or captured
/// answer is consumed. Mask indices are a lossless encoding of 174 i8 flags.
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn replay_fec(meta: &Value, bits: &[u64]) -> Result<Value, String> {
    let vals: [u64; N_LDPC] = bits
        .try_into()
        .map_err(|_| "expected 174 f64 bit patterns")?;
    let llr = vals.map(f64::from_bits);
    if !llr.iter().all(|v| v.is_finite()) {
        return Err("nonfinite Plus LLR".into());
    }
    let maxosd = match meta["maxosd"].as_i64() {
        Some(k @ (-1 | 2)) => k as isize,
        _ => return Err("invalid Plus OSD setting".into()),
    };
    let mut mask = [0i8; N_LDPC];
    for index in meta["mask"].as_array().ok_or("missing Plus mask")? {
        let i = index.as_u64().ok_or("bad Plus mask index")? as usize;
        let entry = mask.get_mut(i).ok_or("Plus mask index out of range")?;
        if *entry != 0 {
            return Err("duplicate Plus mask index".into());
        }
        *entry = 1;
    }
    let backend: PlusFec = fec::binding(meta)?;
    let hit = backend.frozen(meta, &llr, &mask, maxosd)?;
    Ok(json!({"word":hit.as_ref().map(|r|&r.cw),"hard":hit.as_ref().map(|r|r.nharderrors)}))
}

/// All candidates on a pass see the same spectrum, sbase and book. A hit
/// can only alter the PCM for the next scan and the native session's book.
pub(in crate::decode::lib_wsjtx_plus::ft8_decode) struct Batch<'a> {
    pub lane: &'a Lane,
    pub iq: &'a super::super::b24::Iq,
    pub sbase: &'a [f64],
    pub ap: &'a Ft8bApOptions,
    pub book: &'a Option<HashCallBook>,
    pub depth: usize,
    pub imetric: usize,
    pub again: bool,
}

impl Batch<'_> {
    fn align(&self, hz: f64, delay: f64, w: &mut DecodeWorkspace) -> (f64, isize) {
        let mix =
            |w: &mut DecodeWorkspace, hz| self.lane.run(Stage::Down, || self::mix(self.iq, hz, w));
        mix(w, hz);
        let first = self.lane.run(Stage::Align, || {
            with_band(w, |band| {
                let a = (band, delay);
                let v = FIRST.run_ref(&a);
                (a.0, v)
            })
        });
        let center = self.lane.run(Stage::Align, || {
            hz + with_band(w, |band| {
                let a = (band, first);
                let v = SHIFT.run_ref(&a);
                (a.0, v)
            })
        });
        mix(w, center);
        let start = self.lane.run(Stage::Align, || {
            with_band(w, |band| {
                let a = (band, first);
                let v = FINAL.run_ref(&a);
                (a.0, v)
            })
        });
        (center, start)
    }
    fn select(&self, hz: f64, w: &mut DecodeWorkspace) -> Option<(DecodeResult, usize)> {
        let maxosd = if self.depth < 2 { -1 } else { 2 };
        for (trial_id, attempt) in attempts(self.ap).enumerate() {
            attempt.prepare(w);
            if attempt.ap != 0 {
                #[cfg(any(test, feature = "receiver-lab"))]
                if crate::capture::enabled() {
                    attempt.capture(*self.lane, trial_id, hz, self.ap, w, maxosd);
                }
                if !self.lane.run(Stage::Ap, || attempt.overlay(w, self.ap, hz)) {
                    self.lane
                        .decision(Stage::Ap, Some(trial_id), "mask_ineligible");
                    continue;
                }
            }
            if let Some(word) = attempt.decode(self.lane, trial_id, w, maxosd) {
                let (quality, admit) = self.lane.run(Stage::Admit, || {
                    let quality = QUALITY.run(word.nharderrors);
                    (
                        quality,
                        quality && is_wsjtx_acceptable_codeword(&word, self.ap, self.book),
                    )
                });
                if admit {
                    self.lane
                        .decision(Stage::Admit, Some(trial_id), "codeword_selected");
                    return Some((word, attempt.ap));
                }
                self.lane.decision(
                    Stage::Admit,
                    Some(trial_id),
                    if !quality {
                        "hard_error_limit"
                    } else {
                        "codeword_rejected"
                    },
                );
            }
        }
        None
    }
    pub(in crate::decode::lib_wsjtx_plus::ft8_decode) fn process(
        &self,
        hz: f64,
        dt: f64,
        w: &mut DecodeWorkspace,
    ) -> Option<Ft8bResult> {
        let (freq, start) = self.align(hz, dt, w);
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            self.lane.note(
                Stage::Align,
                json!({"hz_bits":freq.to_bits(),"start":start,"imetric":self.imetric}),
            );
        }
        let Some(nsync) = self
            .lane
            .run(Stage::Soft, || metrics(start, self.depth, self.imetric, w))
        else {
            self.lane.decision(Stage::Soft, None, "metrics_unavailable");
            return None;
        };
        let Some(power) = spectrum_noise_power(self.sbase, freq) else {
            self.lane.decision(Stage::Soft, None, "noise_unavailable");
            return None;
        };
        let Some((result, ap_type)) = self.select(freq, w) else {
            self.lane.decision(Stage::Fec, None, "attempts_exhausted");
            return None;
        };
        self.lane.run(Stage::Admit, || {
            // The payload is unpacked again at the native commit boundary.
            // Preserve this second read of the hash book and the tone order.
            let payload = &result.message91[..77];
            let Some(msg) = unpack_candidate_payload(payload, self.ap, self.book) else {
                self.lane.decision(Stage::Admit, None, "unpack_failed");
                return None;
            };
            if msg.trim().is_empty()
                || !is_acceptable_unpacked_message(&msg, message_type(payload).1, self.ap.ncontest)
            {
                self.lane.decision(Stage::Admit, None, "message_rejected");
                return None;
            }
            let tones = get_tones(&result.cw);
            let (local, base) = compute_snr(&w.s8, &tones, power);
            let mut snr = if self.again { local } else { base };
            if snr < -25. {
                if nsync <= 10 {
                    self.lane.decision(Stage::Admit, None, "weak_sync_rejected");
                    return None;
                }
                snr = -25.;
            }
            self.lane.decision(Stage::Admit, None, "candidate_accepted");
            Some(Ft8bResult {
                msg,
                ap_type,
                freq,
                dt: (start as f64 - 1.) * DT2,
                snr,
                itone: std::array::from_fn(|i| i32::from(tones[i])),
            })
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b24_plus_ap_script_selects_the_native_metric_and_mask_order() {
        use crate::decode::lib_wsjtx_plus::ft8_decode::ft8_ap_set;
        let mut ap = Ft8bApOptions {
            isolate_book: false,
            enabled: true,
            cq_only: false,
            nqso_progress: 0,
            ncontest: 0,
            nfqso: 0.,
            nftx: 0.,
            napwid: 50.,
            nzhsym: 41,
            ap_set: ft8_ap_set(None, None, 0),
            mycall: None,
            hiscall: None,
        };
        let sequence = |a: &Ft8bApOptions| {
            attempts(a)
                .map(|step| (step.metric, step.ap))
                .collect::<Vec<_>>()
        };
        assert_eq!(sequence(&ap), [(1, 0), (2, 0), (3, 0), (4, 0), (5, 0)]);
        ap.nzhsym = 50;
        assert_eq!(&sequence(&ap)[5..], &[(1, 1), (3, 1), (1, 2), (3, 2)]);
        ap.nqso_progress = 4;
        assert_eq!(
            &sequence(&ap)[5..],
            &[
                (1, 3),
                (3, 3),
                (1, 4),
                (3, 4),
                (1, 5),
                (3, 5),
                (1, 6),
                (3, 6)
            ]
        );
        ap.cq_only = true;
        assert_eq!(&sequence(&ap)[5..], &[(1, 1), (3, 1)]);
        ap.enabled = false;
        assert_eq!(sequence(&ap).len(), 5);
    }

    #[test]
    fn b24_plus_fec_requires_complete_finite_soft_and_distinct_mask_indices() {
        let bits = [0u64; N_LDPC];
        let valid = json!({"maxosd":2,"mask":[]});
        assert!(replay_fec(&valid, &bits[1..]).is_err());
        assert!(replay_fec(&valid, &[f64::NAN.to_bits(); N_LDPC]).is_err());
        for positions in [vec![0, 0], vec![174], vec![-1]] {
            assert!(replay_fec(&json!({"maxosd":2,"mask":positions}), &bits).is_err());
        }
    }
    #[test]
    fn b24_plus_replay_uses_input_not_expected_word() {
        let payload = crate::decode::packjt77::pack77("CQ K1ABC FN20");
        let word = crate::decode::encode174_91::encode174_91(&payload);
        let input = word
            .iter()
            .map(|b| {
                if *b == 1 {
                    6_f64.to_bits()
                } else {
                    (-6_f64).to_bits()
                }
            })
            .collect::<Vec<_>>();
        let out = replay_fec(&json!({"maxosd":2,"mask":[2,5,112],"word":null}), &input).unwrap();
        assert_eq!(out["word"], json!(word));
    }
}

use super::super::b24::{plus_reference_mode, Iq};
use crate::foundation::{Port, Registry};
type Pair = (Vec<f64>, Vec<f64>);
const DOWN: Port<(Iq, f64, bool), Pair> = Port::new("down.plus");
type SoftOutput = (Option<usize>, Vec<f64>, [Vec<f64>; 5]);
const SOFT: Port<(Pair, isize, usize, usize, bool), SoftOutput> = Port::new("soft.plus");
const QUALITY: Port<usize, bool> = Port::new("accept.plus.hard");
// The original downsampler initializes both output arrays. The symbol
// metrics workspace is separate and reset to the native constructor values,
// including the no-sync return path. Never share session/AP state.
type BandKey = ([u8; 32], u64, bool);
thread_local! {
    static MIX: std::cell::RefCell<DecodeWorkspace> = std::cell::RefCell::new(super::super::create_decode_workspace());
    static METRICS: std::cell::RefCell<DecodeWorkspace> = std::cell::RefCell::new(super::super::create_decode_workspace());
    static BANDS: std::cell::RefCell<crate::live::Memo<BandKey, Pair>> = Default::default();
}
fn live_down(iq: &Iq, hz: f64, mode: bool) -> Pair {
    BANDS.with_borrow_mut(|cache| {
        cache.get(
            (iq.id(), hz.to_bits(), mode),
            if crate::live::stage() >= 2 { 32 } else { 128 },
            || {
                MIX.with_borrow_mut(|w| {
                    ft8_downsample(&iq.0, &iq.1, hz, w);
                    (w.cd0_re.clone(), w.cd0_im.clone())
                })
            },
        )
    })
}
fn live_metrics(
    re: &Vec<f64>,
    im: &Vec<f64>,
    start: isize,
    depth: usize,
    index: usize,
) -> (Option<usize>, Vec<f64>, [Vec<f64>; 5]) {
    METRICS.with_borrow_mut(|w| {
        w.cd0_re.clone_from(re);
        w.cd0_im.clone_from(im);
        for v in [
            &mut w.s8,
            &mut w.cs_re,
            &mut w.cs_im,
            &mut w.s2,
            &mut w.bmeta,
            &mut w.bmetb,
            &mut w.bmetc,
            &mut w.bmetd,
            &mut w.bmete,
        ] {
            v.fill(0.);
        }
        let n = prepare_metrics(start, depth, index, w);
        (
            n,
            w.s8.clone(),
            [
                w.bmeta.clone(),
                w.bmetb.clone(),
                w.bmetc.clone(),
                w.bmetd.clone(),
                w.bmete.clone(),
            ],
        )
    })
}
pub(crate) fn register(r: &mut Registry) {
    pre_ap::register(r);
    r.add(&FIRST, "plus.time.v1", |((a, b), t)| {
        find_best_time_offset(a, b, *t).ibest
    });
    r.add(&SHIFT, "plus.frequency.v1", |((a, b), i)| {
        find_best_frequency_shift(a, b, *i).delfbest
    });
    r.add(&FINAL, "plus.refine.v1", |((a, b), i)| {
        if crate::live::level() >= 2 {
            refine_time_offset(a, b, *i, &mut [0.; 9]).ibest
        } else {
            refine_time_offset(a, b, *i, &mut super::super::create_decode_workspace().ss).ibest
        }
    });
    r.add(&DOWN, "plus.200hz.v1", |(iq, hz, mode)| {
        if crate::live::level() >= 2 {
            return live_down(iq, *hz, *mode);
        }
        let mut w = super::super::create_decode_workspace();
        ft8_downsample(&iq.0, &iq.1, *hz, &mut w);
        (w.cd0_re, w.cd0_im)
    });
    r.add(
        &SOFT,
        "plus.metrics.v1",
        |((re, im), start, depth, index, _)| {
            if crate::live::level() >= 2 {
                return live_metrics(re, im, *start, *depth, *index);
            }
            let mut w = super::super::create_decode_workspace();
            w.cd0_re.clone_from(re);
            w.cd0_im.clone_from(im);
            let n = prepare_metrics(*start, *depth, *index, &mut w);
            (n, w.s8, [w.bmeta, w.bmetb, w.bmetc, w.bmetd, w.bmete])
        },
    );
    r.add(&QUALITY, "plus.hard.v1", |n| *n <= 36);
}
pub(in crate::decode::lib_wsjtx_plus::ft8_decode) fn mix(
    iq: &Iq,
    hz: f64,
    w: &mut DecodeWorkspace,
) {
    (w.cd0_re, w.cd0_im) = DOWN.run((iq.clone(), hz, plus_reference_mode()));
}
pub(in crate::decode::lib_wsjtx_plus::ft8_decode) fn metrics(
    start: isize,
    depth: usize,
    index: usize,
    w: &mut DecodeWorkspace,
) -> Option<usize> {
    let (n, s8, bits) = with_band(w, |band| {
        let a = (band, start, depth, index, plus_reference_mode());
        let v = SOFT.run_ref(&a);
        (a.0, v)
    });
    w.s8 = s8;
    [w.bmeta, w.bmetb, w.bmetc, w.bmetd, w.bmete] = bits;
    n
}
pub(in crate::decode::lib_wsjtx_plus::ft8_decode) fn locate(
    iq: &Iq,
    hz: f64,
    delay: f64,
    w: &mut DecodeWorkspace,
) -> (f64, isize) {
    mix(iq, hz, w);
    let first = with_band(w, |band| {
        let a = (band, delay);
        let v = FIRST.run_ref(&a);
        (a.0, v)
    });
    let center = hz
        + with_band(w, |band| {
            let a = (band, first);
            let v = SHIFT.run_ref(&a);
            (a.0, v)
        });
    mix(iq, center, w);
    (
        center,
        with_band(w, |band| {
            let a = (band, first);
            let v = FINAL.run_ref(&a);
            (a.0, v)
        }),
    )
}

fn with_band<T>(w: &mut DecodeWorkspace, run: impl FnOnce(Pair) -> (Pair, T)) -> T {
    if crate::live::level() < 2 {
        return run((w.cd0_re.clone(), w.cd0_im.clone())).1;
    }
    let (pair, out) = run((std::mem::take(&mut w.cd0_re), std::mem::take(&mut w.cd0_im)));
    (w.cd0_re, w.cd0_im) = pair;
    out
}
const FIRST: Port<(Pair, f64), isize> = Port::new("align.plus.time");
const SHIFT: Port<(Pair, isize), f64> = Port::new("align.plus.frequency");
const FINAL: Port<(Pair, isize), isize> = Port::new("align.plus.refine");

#[test]
fn b30_plus_workspace_reuse_matches_fresh_native_bits() {
    use crate::foundation::wire::Wire;
    let mut native = super::super::create_decode_workspace();
    let mut signal =
        std::sync::Arc::unwrap_or_clone(super::super::b24::spectrum(&vec![0.; 180000]));
    for (k, x) in signal.0.iter_mut().enumerate() {
        *x = (k as f64 * 0.57).sin();
    }
    let iq = Iq::new(signal);
    for hz in [1100., 2900., 1100., 490., 1111.25] {
        ft8_downsample(&iq.0, &iq.1, hz, &mut native);
        let (re, im) = live_down(&iq, hz, false);
        assert_eq!(native.cd0_re.bytes(), re.bytes());
        assert_eq!(native.cd0_im.bytes(), im.bytes());
        for idx in [1, 2] {
            let mut fresh = super::super::create_decode_workspace();
            fresh.cd0_re.clone_from(&re);
            fresh.cd0_im.clone_from(&im);
            let n = prepare_metrics(100, 3, idx, &mut fresh);
            let expected = (
                n,
                fresh.s8,
                [
                    fresh.bmeta,
                    fresh.bmetb,
                    fresh.bmetc,
                    fresh.bmetd,
                    fresh.bmete,
                ],
            );
            assert!(expected.bytes() == live_metrics(&re, &im, 100, 3, idx).bytes());
        }
    }
    let zeros = vec![0.; native.cd0_re.len()];
    let (n, _, bits) = live_metrics(&zeros, &zeros, 100, 3, 1);
    assert!(n.is_none());
    assert!(bits.iter().flatten().all(|&x| x == 0.));
}
