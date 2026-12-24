//! B24 自研多轮调度. Child of lib_wsjtx_plus::ft8_decode.
//! Source contracts: WSJT-X d89fe30c lib/ft8_decode.f90 and ft8rs 7271a73
//! lib_wsjtx_plus/{ft8_decode.rs,ft8/sync8.rs,subtractft8.rs}. This module
//! only owns window and pass sequencing. Kernels and their input ABI remain
//! native. No call into the standalone search, stream or profile entry points.
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use super::ft8b::b24::{replay_bare, replay_fec};

// Adapt only the public BP result. The Plus OSD kernel cannot return
// JTDX's dmin. A JTDX flow must keep its own OSD in the fallback slot.
pub(crate) fn plus_bp(
    llr: &[f64],
    mask: &[i8],
    budget: usize,
) -> Option<crate::decode::decode174_91::DecodeResult> {
    crate::decode::lib_wsjtx_plus::bpdecode174_91::bp_decode174_91_with_posteriors(
        llr, mask, budget, 0, 0, false,
    )
    .decoded
}
pub(crate) fn plus_reference_mode() -> bool {
    use crate::decode::lib_wsjtx_plus::fft;
    fft::mode() == fft::Mode::Reference
}
use super::ft8b::b24::Batch;
use super::*;
use crate::native::{Lane, Stage};
use std::collections::HashSet;

pub(in crate::decode::lib_wsjtx_plus) struct Output {
    pub messages: Vec<DecodedMessage>,
    pub sbase: Vec<f64>,
    pub residual: Vec<f64>,
    pub retry: Option<FinalRetry>,
}

/// One spectrum belongs to one scan. Its lifetime ends before the next
/// residual scan unless the configured recovery ports need that exact FFT.
type Spectrum = std::sync::Arc<(Vec<f64>, Vec<f64>)>;
struct Settings {
    depth: usize,
    again: bool,
    bounds: (f64, f64),
    gate: f64,
    count: usize,
    ap: Ft8bApOptions,
    book: Option<HashCallBook>,
}

impl From<DecodeOptions> for Settings {
    fn from(o: DecodeOptions) -> Self {
        let depth = o.ndepth.unwrap_or(3);
        let again = o.nagain.unwrap_or(false);
        let nfqso = o.nfqso.unwrap_or(0.);
        let bounds = if again {
            (nfqso - 20., nfqso + 20.)
        } else {
            (o.nfa.unwrap_or(200.), o.nfb.unwrap_or(3000.))
        };
        let ncontest = o.ncontest.unwrap_or(0);
        let ap = Ft8bApOptions {
            enabled: o.lft8apon.unwrap_or(true),
            cq_only: o.lapcqonly.unwrap_or(false),
            nqso_progress: o.nQSOProgress.unwrap_or(0).min(5),
            nzhsym: o.nzhsym.unwrap_or(50),
            ncontest,
            nfqso,
            nftx: o.nftx.unwrap_or(0.),
            napwid: o.napwid.unwrap_or(50.),
            ap_set: ft8_ap_set(o.mycall.as_deref(), o.hiscall.as_deref(), ncontest),
            mycall: o.mycall,
            hiscall: o.hiscall,
            isolate_book: false,
        };
        Self {
            depth,
            again,
            bounds,
            ap,
            gate: o.syncmin.unwrap_or_else(|| default_outer_sync_min(depth)),
            count: o.ncand.unwrap_or(1000),
            book: o.hashcallbook,
        }
    }
}

impl Settings {
    fn handoff(&self, s: Spectrum, peaks: Vec<Candidate>) -> FinalRetry {
        let mut ap_options = self.ap.clone();
        let cq_ap =
            ap_options.enabled && (ap_options.cq_only || matches!(ap_options.nqso_progress, 0 | 5));
        ap_options.enabled = false;
        let (re, im) = std::sync::Arc::unwrap_or_clone(s);
        FinalRetry {
            peaks,
            cx_re: re,
            cx_im: im,
            ap_options,
            book: self.book.as_ref().map(HashCallBook::clone_book),
            depth: self.depth,
            limit: self.count.min(FINAL_RETRY_CANDIDATES),
            cq_ap,
        }
    }
}

/// CQ recovery consumes its input to transfer ownership to the next epoch.
/// A configuration may place it before local/adaptive processing. In that
/// case give it a private copy instead of disabling subsequent consumers.
pub(in crate::decode::lib_wsjtx_plus) fn fork_retry(r: &FinalRetry) -> FinalRetry {
    FinalRetry {
        peaks: r.peaks.clone(),
        cx_re: r.cx_re.clone(),
        cx_im: r.cx_im.clone(),
        ap_options: r.ap_options.clone(),
        book: r.book.as_ref().map(HashCallBook::clone_book),
        depth: r.depth,
        limit: r.limit,
        cq_ap: r.cq_ap,
    }
}

struct Window {
    lane: Lane,
    settings: Settings,
    retain: bool,
    seen: HashSet<String>,
    output: Output,
}

impl Window {
    fn hit(&mut self, row: Ft8bResult, sync: f64, deliver: &mut impl FnMut(&DecodedMessage)) {
        let key = normalize_message_key(&row.msg);
        if self.seen.insert(key) {
            let msg = DecodedMessage {
                freq: row.freq,
                dt: row.dt - 0.5,
                snr: row.snr,
                sync,
                ap_type: row.ap_type,
                msg: row.msg,
                itone: row.itone.to_vec(),
            };
            self.lane.run(Stage::Emit, || deliver(&msg));
            self.output.messages.push(msg);
        }
        // A duplicate can still identify a waveform to subtract. Only the
        // next pass will observe the modified PCM via a new spectrum.
        if self.lane.enabled(Stage::Cancel) {
            self.lane.run(Stage::Cancel, || {
                crate::decode::lib_wsjtx_plus::subtractft8::subtract_ft8(
                    &mut self.output.residual,
                    &row.itone,
                    row.freq,
                    row.dt,
                )
            });
        }
    }
    fn pass(&mut self, pass: usize, deliver: &mut impl FnMut(&DecodedMessage)) {
        let lane = self.lane;
        let opt = &self.settings;
        #[cfg(any(test, feature = "receiver-lab"))]
        lane.audio64(&self.output.residual);
        let spectrum = lane.run(Stage::Context, || spectrum(&self.output.residual));
        let selected = Block::from_arc(spectrum.clone());
        let may_finish = pass == lane.passes() || pass == 2 && self.seen.is_empty();
        let mut peaks = Vec::new();
        let (scan, sbase) = lane.run(Stage::Scan, || {
            detect(
                &self.output.residual,
                opt.bounds.0,
                opt.bounds.1,
                opt.gate,
                opt.ap.nfqso,
                opt.count,
                (self.retain && may_finish).then_some(&mut peaks),
            )
        });
        // Native sync8 reports seconds relative to nominal DT. Only a
        // successful fine alignment reports absolute symbol-start seconds.
        lane.peaks(scan.iter().map(|p| (p.freq, p.dt, p.sync)));
        self.output.sbase = sbase;
        let mut scratch = create_decode_workspace();
        for (index, p) in scan.iter().enumerate() {
            let batch = Batch {
                lane: &lane,
                iq: &selected,
                sbase: &self.output.sbase,
                ap: &self.settings.ap,
                book: &self.settings.book,
                depth: self.settings.depth,
                imetric: if pass == 1 { 1 } else { 2 },
                again: self.settings.again,
            };
            let decoded = lane.candidate(index, || batch.process(p.freq, p.dt, &mut scratch));
            if let Some(row) = decoded {
                self.hit(row, p.sync, deliver)
            }
        }
        drop(selected);
        if self.retain && (pass == lane.passes() || pass == 2 && self.seen.is_empty()) {
            self.output.retry = Some(self.settings.handoff(spectrum, peaks));
        }
    }
}

pub(in crate::decode::lib_wsjtx_plus) fn search(
    lane: Lane,
    pcm: &[f64],
    opts: DecodeOptions,
    retain: bool,
    mut deliver: impl FnMut(&DecodedMessage),
) -> Output {
    // The B24 replay protocol is unbounded. Never silently ignore a live deadline.
    assert!(opts.search_deadline.is_none());
    let seen = opts
        .initial_messages
        .iter()
        .map(|s| normalize_message_key(s))
        .collect();
    let output = Output {
        messages: vec![],
        sbase: vec![],
        residual: pcm[..NMAX.min(pcm.len())].to_vec(),
        retry: None,
    };
    let mut window = Window {
        lane,
        settings: opts.into(),
        retain,
        seen,
        output,
    };
    lane.run(Stage::Passes, || {
        for pass in 1..=lane.passes() {
            if pass == 3 && (window.settings.depth == 1 || window.seen.is_empty()) {
                break;
            }
            lane.visit(pass, window.settings.ap.nzhsym, || {
                window.pass(pass, &mut deliver)
            });
        }
    });
    window.output
}

#[cfg(test)]
#[test]
fn b24_plus_retains_only_final_spectrum_and_cq_eligibility() {
    let opt = DecodeOptions {
        ncand: Some(5),
        lft8apon: Some(true),
        ..DecodeOptions::default()
    };
    let settings = Settings::from(opt);
    let shared = Spectrum::new((vec![1.], vec![-1.]));
    let mut retry = settings.handoff(shared.clone(), Vec::new());
    retry.cx_im[0] = 7.;
    assert_eq!(shared.1, [-1.]);
    let mut other = fork_retry(&retry);
    assert_eq!(other.limit, 5);
    assert!(other.cq_ap && !other.ap_options.enabled);
    other.cx_re[0] = 3.;
    assert_eq!(retry.cx_re, [1.]);
}

use crate::foundation::{Block, Port, Registry};
pub(super) type Iq = Block<(Vec<f64>, Vec<f64>)>;
crate::foundation::wire::fields!(Candidate, freq, dt, sync);
type SpectrumInput = (Vec<f64>, bool);
const FFT: Port<SpectrumInput, (Vec<f64>, Vec<f64>)> = Port::new("spectrum.plus");
type SearchWindow = (SpectrumInput, f64, f64, f64, f64, usize, bool);
type SearchResult = (Vec<Candidate>, Vec<f64>, Vec<Candidate>);
const SEARCH: Port<SearchWindow, SearchResult> = Port::new("search.plus");
pub(super) fn spectrum(pcm: &[f64]) -> Spectrum {
    FFT.run_arc((pcm.to_vec(), plus_reference_mode()), 6)
}
pub(super) fn detect(
    pcm: &[f64],
    a: f64,
    b: f64,
    g: f64,
    q: f64,
    n: usize,
    more: Option<&mut Vec<Candidate>>,
) -> (Vec<Candidate>, Vec<f64>) {
    let (hits, base, extra) = SEARCH.run((
        (pcm.to_vec(), plus_reference_mode()),
        a,
        b,
        g,
        q,
        n,
        more.is_some(),
    ));
    if let Some(m) = more {
        m.extend(extra)
    }
    (hits, base)
}
pub(crate) fn register(r: &mut Registry) {
    r.add(&FFT, "plus.r2c.v1", |(pcm, _)| {
        let mut re = vec![0.; NFFT1_LONG];
        let mut im = vec![0.; NFFT1_LONG];
        re[..pcm.len()].copy_from_slice(pcm);
        four2a_r2c_packed(&mut re, &mut im);
        (re, im)
    });
    r.add(
        &SEARCH,
        "plus.sync8.v1",
        |((pcm, _), a, b, g, q, n, more)| {
            let mut extra = Vec::new();
            let (hits, base) =
                sync8_with_peaks(pcm, *a, *b, *g, *q, *n, more.then_some(&mut extra));
            (hits, base, extra)
        },
    );
    super::ft8b::b24::register(r);
}
