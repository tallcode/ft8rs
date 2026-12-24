//! Single-slot field receiver. The blind search has no native rows, call memory,
//! AP bits or access to future slots. Only direct blind hits may supply templates.
//! All publication goes through Hybrid's existing exp ledger.
use super::*;
use std::f64::consts::LN_2;
mod phase;
use phase::*;
pub(super) use phase::{
    channel, code_extrinsic, data_index, demap, refine_peak, score, transition, Channel, Peak,
};
mod echo;
mod track;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Stage {
    Baseline,
    #[cfg(test)]
    Serial,
    #[cfg(test)]
    Shared,
    Cross,
    Terminal,
    #[cfg(test)]
    Control,
}
impl Stage {
    pub(crate) fn current() -> Self {
        #[cfg(test)]
        match std::env::var("FT8RS_STAGE").as_deref() {
            Ok("A") => return Self::Baseline,
            Ok("B") => return Self::Serial,
            Ok("C") => return Self::Shared,
            Ok("D") => return Self::Cross,
            Ok("E") => return Self::Terminal,
            Ok("control") => return Self::Control,
            _ => {}
        }
        Self::Terminal
    }
}

#[cfg_attr(test, derive(serde::Serialize))]
#[derive(Default, Debug, Clone)]
pub struct FieldDiagnostics {
    pub elapsed: Duration,
    pub history_senders: usize,
    /// Includes the terminal fading retries, even when using public format bits.
    pub blind_calls: usize,
    /// Subset of blind_calls spent on fading retries.
    pub fade_calls: usize,
    /// Fading attempts using public format bits, including dual-rate attempts.
    pub fade_hint_calls: usize,
    /// Dual-rate subset of fade_calls, including attempts with hints.
    pub fade_dual_calls: usize,
    pub floor_calls: usize,
    pub cross_calls: usize,
    pub ap_calls: usize,
    pub ap_rejected: usize,
    pub ap_accepted: usize,
    pub call_hint_calls: usize,
    pub call_hint_accepted: usize,
    pub track_calls: usize,
    pub exhausted: bool,
    pub methods: Vec<String>,
    #[cfg(test)]
    pub observations: Vec<(String, StreamDecodedMessage)>,
}

#[derive(Default)]
pub(crate) struct Cache(OnceLock<(Vec<Band>, Vec<Candidate>)>);
impl Cache {
    pub(super) fn prepared(&self) -> Option<&(Vec<Band>, Vec<Candidate>)> {
        self.0.get()
    }
}

// The engine assigns whole driver blocks to a slot. A slightly short N50
// still contains complete frames. Never infer the final pilot from FFT padding.
const MIN_CAPTURE: usize = 172_800;
fn complete(band: &Band, dt: f64) -> bool {
    let t = ((dt + 0.5) * 200.).round();
    (-0.5..=1.86).contains(&dt) && t + (79 * 32) as f64 <= band.observed_end as f64
}

struct Hit {
    row: StreamDecodedMessage,
    projected: bool,
}

struct Session<'a> {
    deadline: Instant,
    range: std::ops::RangeInclusive<f64>,
    accepted: Vec<Hit>,
    retry: Vec<Peak>,
    projected: bool,
    bank: Option<field_ap::Bank>,
    diag: FieldDiagnostics,
    emit: &'a mut dyn FnMut(&StreamDecodedMessage),
}

// The five phase models, alternate peaks, local suppression, tracking,
// edge likelihoods, and two echo searches all have finite queue sizes.
const BLIND_LIMIT: usize = 15 * LIMIT + MAX_ADDITIONAL_FEC + 854 + 288 + 348 + 216 + 132;
const CROSS_LIMIT: usize = 96;
impl Session<'_> {
    fn stopped(&self) -> bool {
        Instant::now() >= self.deadline || self.diag.blind_calls >= BLIND_LIMIT
    }
    fn taken(&self, p: Peak) -> bool {
        self.accepted
            .iter()
            .any(|h| (h.row.freq - p.f).abs() < 1.4 && (h.row.dt - p.dt).abs() < 0.06)
    }
    fn decode(&mut self, llr: &[f64]) -> Option<(String, [i32; 79])> {
        if self.stopped() {
            return None;
        }
        self.diag.blind_calls += 1;
        decode_with_tones(llr)
    }
    fn accept(&mut self, row: StreamDecodedMessage, method: &str, unique: bool) {
        if !self.range.contains(&row.freq)
            || !row.sync.is_finite()
            || !row.snr.is_finite()
            || !valid_tones(&row.itone)
            || Instant::now() >= self.deadline
            || self.accepted.iter().any(|h| {
                if unique {
                    h.row.itone == row.itone || h.row.msg == row.msg
                } else {
                    h.row.itone == row.itone
                        && (h.row.freq - row.freq).abs() < 5.
                        && (h.row.dt - row.dt).abs() < 0.3
                }
            })
        {
            return;
        }
        (self.emit)(&row);
        self.diag.record(method, &row);
        if let Some(bank) = &mut self.bank {
            bank.retire(row.freq, row.dt);
        }
        self.accepted.push(Hit {
            row,
            projected: self.projected,
        });
    }

    fn attempt(
        &mut self,
        p: Peak,
        ch: &Channel,
        width: f64,
        rounds: usize,
        method: &str,
        gate: Option<&Band>,
    ) {
        if ch.pilot < 31. || !self.range.contains(&p.f) || self.stopped() {
            return;
        }
        let tr = transition(width);
        let (mut llr, unrestricted) = demap(ch, &tr, &[0.; 174]);
        let mut prior = [0.; 174];
        let mut passed = false;
        for iter in 0..rounds {
            if self.stopped() {
                return;
            }
            if iter > 0 {
                feedback(&mut prior, &llr);
                llr = demap(ch, &tr, &prior).0;
            }
            let Some((message, tones)) = self.decode(&llr) else {
                continue;
            };
            let (bits, halves, wins) = score(ch, &tones, &tr, unrestricted);
            if !quality(bits, halves, wins) {
                if bits.is_finite() && gate.is_none() {
                    self.retry.push(Peak { score: bits, ..p });
                }
                continue;
            }
            if let Some(b) = gate {
                if !supported(&b.spectra(p.f, p.dt, 0.), &tones) {
                    break;
                }
            }
            self.accept(message_row(p, message, tones, bits, ch), method, false);
            passed = true;
            if method != "phase" {
                break;
            }
        }
        if !passed && !self.projected && gate.is_none() && !self.taken(p) {
            if let Some(bank) = &mut self.bank {
                bank.push(p, ch, width, None);
            }
        }
    }
}

const MIN_EVIDENCE_BITS: f64 = 91.;

fn quality(bits: f64, halves: [f64; 2], wins: usize) -> bool {
    bits >= MIN_EVIDENCE_BITS && halves.iter().all(|x| *x > 1.) && wins >= 18
}
pub(super) fn supported(s: &Spectrum, tones: &[i32; 79]) -> bool {
    let (sync, pairs) = support(s, tones);
    sync >= 2. && pairs >= 8.
}
fn message_row(
    p: Peak,
    msg: String,
    itone: [i32; 79],
    sync: f64,
    ch: &Channel,
) -> StreamDecodedMessage {
    StreamDecodedMessage {
        freq: p.f,
        dt: p.dt,
        snr: 10. * (ch.rho * 6.25 / 2500.).log10(),
        sync,
        msg,
        itone,
    }
}
pub(super) fn feedback(prior: &mut [f64; 174], llr: &[f64]) {
    for (w, x) in prior.iter_mut().zip(code_extrinsic(llr)) {
        *w = (0.45 * *w + 0.55 * x).clamp(-4., 4.);
    }
}

fn direct(bands: &[Band], out: &mut Session<'_>) -> Vec<Peak> {
    let peaks: Vec<_> = acquire_phase(bands, &out.range, out.deadline)
        .into_iter()
        .take_while(|_| !out.stopped())
        .map(|p| refine_peak(&bands[p.band], p))
        .collect();
    if out.stopped() {
        return Vec::new();
    }
    let shared: Vec<_> = peaks
        .iter()
        .map(|p| bands[p.band].spectra(p.f, p.dt, 0.))
        .collect();
    let standard: Vec<_> = shared.iter().map(|s| channel(s, false)).collect();
    for (width, shift, robust) in [
        (0.40, 0., false),
        (0.16, 0., false),
        (1., 0., true),
        (0.50, -0.010, true),
        (0.50, 0.010, true),
    ] {
        for (rank, &raw) in peaks.iter().enumerate() {
            if out.stopped() {
                return Vec::new();
            }
            let p = Peak {
                dt: raw.dt + shift,
                ..raw
            };
            if !complete(&bands[p.band], p.dt) {
                continue;
            }
            let temp;
            let ch = if !robust {
                &standard[rank]
            } else {
                temp = if shift == 0. {
                    channel(&shared[rank], true)
                } else {
                    channel(&bands[p.band].spectra(p.f, p.dt, 0.), true)
                };
                &temp
            };
            if ch.pilot >= if width == 0.40 { 31. } else { 35. } {
                out.attempt(p, ch, width, 3, "phase", None);
            }
        }
    }
    let mut queue = Vec::new();
    for (rank, c) in contrast_search(bands, &out.range, out.deadline)
        .into_iter()
        .enumerate()
    {
        if out.stopped() {
            break;
        }
        if out.taken(c) {
            continue;
        }
        let b = &bands[c.band];
        let p = contrast_peak(b, c);
        if out.taken(p) {
            continue;
        }
        let s = smooth(b, p);
        let first = channel(&s, false);
        if first.pilot >= 35. {
            let rounds = if rank < FEEDBACK_RANKS { 3 } else { 1 };
            out.attempt(p, &first, 0.42, rounds, "window", None);
            if !out.taken(p) {
                out.attempt(p, &channel(&s, true), 0.95, rounds, "window-wide", None);
            }
            if !out.taken(p) {
                out.attempt(
                    p,
                    &channel(&b.spectra(p.f, p.dt, 0.), false),
                    0.50,
                    rounds,
                    "center",
                    None,
                );
            }
        }
        queue.push(Peak {
            score: first.pilot,
            ..p
        });
    }
    let mut retry = std::mem::take(&mut out.retry);
    retry.sort_by(|x, y| y.score.total_cmp(&x.score));
    let mut seen = Vec::<Peak>::new();
    for p in retry {
        if seen.len() >= 5 || p.score < 70. || out.stopped() {
            break;
        }
        if out.taken(p)
            || seen
                .iter()
                .any(|q| (p.f - q.f).abs() < 0.5 && (p.dt - q.dt).abs() < 0.04)
        {
            continue;
        }
        seen.push(p);
        let b = &bands[p.band];
        let s = b.spectra(p.f, p.dt, 0.);
        out.attempt(p, &channel(&s, true), 0.43, 3, "robust", Some(b));
        if !out.taken(p) {
            out.attempt(p, &adaptive(&s), 0.19, 3, "slower", Some(b));
        }
    }
    for (rank, &p) in queue.iter().enumerate() {
        if out.stopped() {
            break;
        }
        if out.taken(p) || p.score < 35. {
            continue;
        }
        let b = &bands[p.band];
        out.attempt(
            p,
            &adaptive(&smooth(b, p)),
            0.30,
            if rank < 40 { 3 } else { 1 },
            "noise",
            Some(b),
        );
    }
    queue
}

fn suppress(bands: &[Band], out: &mut Session<'_>) -> Vec<(usize, Peak)> {
    let mut probes = Vec::new();
    out.projected = true;
    for anchor in 0..out.accepted.len().min(24) {
        if out.stopped() {
            break;
        }
        let neighbor = &out.accepted[anchor];
        let freq = neighbor.row.freq;
        let index = bands
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (a.center - freq).abs().total_cmp(&(b.center - freq).abs()))
            .unwrap()
            .0;
        let b = project_neighbor(&bands[index], neighbor);
        for c in contrast_search(std::slice::from_ref(&b), &out.range, out.deadline)
            .into_iter()
            .take(3)
        {
            if (c.f - freq).abs() > 46. || out.taken(c) {
                continue;
            }
            let p = contrast_peak(&b, c);
            let ch = channel(&smooth(&b, p), false);
            if ch.pilot < 42. || out.taken(p) {
                continue;
            }
            probes.push((
                anchor,
                Peak {
                    band: index,
                    score: ch.pilot,
                    ..p
                },
            ));
            out.attempt(p, &ch, 0.4, 3, "null", Some(&b));
            if ch.pilot >= 55. {
                for dir in [-1., 1.] {
                    if out.taken(p) {
                        break;
                    }
                    let pt = Peak {
                        f: p.f + dir * 0.16,
                        ..p
                    };
                    out.attempt(
                        pt,
                        &channel(&smooth(&b, pt), false),
                        0.4,
                        3,
                        "null-offset",
                        Some(&b),
                    );
                }
            }
        }
    }
    out.projected = false;
    probes.sort_by(|a, b| b.1.score.total_cmp(&a.1.score));
    probes
}

// Use the older noncoherent search to propose locations to the phase model.
// Blanking and line removal affect this private retry only. No recovered
// messages enter the candidate search or the AP bank.
fn cross(
    samples: &[f32],
    raw: &[f64],
    bands: &[Band],
    candidates: &[Candidate],
    out: &mut Session<'_>,
) {
    if out.stopped() {
        return;
    }
    let blanked = impulse::blank(samples);
    let cleaned = clean_lines(blanked.as_ref().map_or(raw, |b| b.0.as_slice()));
    let private;
    let (views, seeds, name) = if cleaned != raw {
        private = discover(&cleaned, *out.range.start(), *out.range.end());
        (&private.0[..], &private.1[..], "cross-clean")
    } else {
        (bands, candidates, "cross-raw")
    };
    let base = out.diag.blind_calls;
    out.projected = true;
    for c in seeds.iter().take(CROSS_LIMIT / 6) {
        if out.stopped() {
            break;
        }
        let band = &views[c.band];
        let at = Peak {
            band: c.band,
            f: c.f,
            dt: c.dt,
            score: c.score,
        };
        if !complete(band, at.dt) || out.taken(at) {
            continue;
        }
        for p in [refine_peak(band, at), contrast_peak(band, at)] {
            if out.taken(p) {
                continue;
            }
            let s = band.spectra(p.f, p.dt, 0.);
            out.attempt(p, &channel(&s, false), 0.4, 3, name, Some(band));
        }
    }
    out.diag.cross_calls = out.diag.blind_calls - base;
    out.diag.blind_calls = base;
}

pub(crate) struct Job<'a> {
    pub stage: Stage,
    pub samples: &'a [f32],
    pub low: f64,
    pub high: f64,
    pub deadline: Instant,
    pub allow_reports: bool,
    pub context: PolarApContext<'a>,
    pub history: &'a [(String, f64)],
    pub cache: &'a Cache,
}

impl Job<'_> {
    pub(crate) fn run(self, emit: &mut dyn FnMut(&StreamDecodedMessage)) -> FieldDiagnostics {
        let mut modes = Vec::new();
        match self.stage {
            Stage::Terminal => modes.push((field_ap::Mode::Terminal, "terminal")),
            #[cfg(test)]
            Stage::Control => modes.push((field_ap::Mode::Control, "control")),
            _ => {}
        }
        self.evaluate(emit, &modes)
    }

    fn evaluate(
        self,
        emit: &mut dyn FnMut(&StreamDecodedMessage),
        modes: &[(field_ap::Mode, &str)],
    ) -> FieldDiagnostics {
        let start = Instant::now();
        let Self {
            samples,
            stage,
            low,
            high,
            deadline,
            context,
            allow_reports,
            history,
            cache,
        } = self;
        let samples = &samples[..samples.len().min(180000)];
        if stage == Stage::Baseline
            || samples.len() < MIN_CAPTURE
            || !low.is_finite()
            || !high.is_finite()
            || low.max(200.) >= high.min(3000.)
            || samples.iter().any(|v| !v.is_finite())
            || samples.iter().all(|v| *v == 0.)
            || start >= deadline
        {
            return FieldDiagnostics::default();
        }
        let (low, high) = (low.max(200.), high.min(3000.));
        let audio: Vec<_> = samples.iter().copied().map(f64::from).collect();
        let spectrum = slot_fft(&audio);
        let (bands, candidates) = cache
            .0
            .get_or_init(|| discover_spectrum(&spectrum, audio.len(), low, high));
        let mut out = Session {
            deadline,
            range: low..=high,
            accepted: Vec::new(),
            retry: Vec::new(),
            projected: false,
            bank: (context.enabled && !modes.is_empty()).then(field_ap::Bank::default),
            diag: FieldDiagnostics::default(),
            emit,
        };
        out.diag.history_senders = history.len();
        let queue = direct(bands, &mut out);
        let probes = suppress(bands, &mut out);
        if !out.stopped() {
            track::run(bands, &queue, &probes, &mut out);
        }
        if !out.stopped() {
            echo::run(bands, &queue, &mut out);
        }
        // Keep the independent floor arm out of the fixed v9 anchor list.
        out.diag.floor_calls = field_floor::recover(
            &audio,
            &spectrum,
            bands,
            candidates,
            low..=high,
            deadline,
            &mut |r, bits| {
                if let Some(itone) = r.tones {
                    let row = StreamDecodedMessage {
                        freq: r.f,
                        dt: r.dt,
                        snr: 10. * (bits / (12.64 * 2500.)).log10(),
                        sync: bits,
                        msg: r.msg,
                        itone,
                    };
                    out.accept(row, &r.method, false);
                }
            },
        );
        if stage >= Stage::Cross {
            cross(samples, &audio, bands, candidates, &mut out);
        }
        if let Some(bank) = out.bank.take() {
            let existing: Vec<_> = out.accepted.iter().map(|h| h.row.clone()).collect();
            for &(mode, name) in modes {
                let stats = bank.run_with_history(
                    context,
                    history,
                    mode,
                    low,
                    high,
                    deadline,
                    &existing,
                    &mut |row| {
                        out.diag.record(name, row);
                        (out.emit)(row);
                    },
                );
                out.diag.call_hint_calls += stats.call_hint_calls;
                out.diag.call_hint_accepted += stats.call_hint_accepted;
                out.diag.track_calls += stats.track_calls;
                out.diag.ap_calls += stats.calls;
                out.diag.ap_rejected += stats.rejected;
                out.diag.ap_accepted += stats.accepted;
            }
        }
        // Run last, after dropping the AP bank. Only the original, unprojected
        // bands and the two public-format permissions reach this pass.
        if stage == Stage::Terminal && !out.stopped() {
            out.projected = false;
            track::fade::run(bands, &queue, &mut out, context.enabled, allow_reports);
        }
        out.diag.exhausted = out.stopped();
        out.diag.elapsed = start.elapsed();
        out.diag
    }
}

impl FieldDiagnostics {
    fn record(&mut self, method: &str, _row: &StreamDecodedMessage) {
        self.methods.push(method.to_string());
        #[cfg(test)]
        self.observations.push((method.to_string(), _row.clone()));
    }
}
#[cfg(test)]
mod tests;
