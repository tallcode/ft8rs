//! B10 P4, private child of neural::gate. Timing and carrier seeds are
//! observations only. Re-estimate Costas support, channel and features from
//! unmodified private PCM. No writes to either NN history or to native paths.
//! Source: ft8rs 7271a73 gate/signal.rs::candidates (Costas ratio),
//! gate/targeted.rs::evaluate (screen + v5 + FEC), gate/supplement.rs::emit
//! (same-sender and ghost checks). Reuse the actual implementations for
//! alignment, feature extraction, inference, decoding and publication.
use super::*;
use crate::new_hybrid::CandidateHint;
use std::time::Duration;

const CENTERS: usize = 96;
const TAIL: Duration = Duration::from_millis(220);
const BATCH: usize = 16;

#[derive(serde::Serialize, Default)]
struct Report {
    blind_rows: usize,
    extra_rows: usize,
    received: usize,
    valid: usize,
    groups: usize,
    seeds: usize,
    aligned: usize,
    screened: usize,
    inferred: usize,
    decoded: usize,
    duplicates: usize,
    elapsed_ms: f64,
    limited: bool,
    error: Option<String>,
}

// Same sync ratio as the original gate's single-pass search, evaluated
// only at graph coordinates. DC of each candidate is tone 0. The zero
// point of FT8 DT is 0.5 seconds after the start of the WAV.
fn support(spectrum: &[Vec<f32>], frequency: f64, dt: f64) -> Option<Peak> {
    let bin = (frequency / 3.125).round() as usize;
    let start = ((dt + 0.5) * 25.).round() as i32;
    let (mut good, mut total, mut count) = (0., 0., 0);
    for base in [0, 36, 72] {
        for (i, tone) in [3usize, 1, 4, 0, 6, 5, 2].into_iter().enumerate() {
            let Some(row) = spectrum.get((start + 4 * (base + i as i32)) as usize) else {
                continue;
            };
            let s = row.get(bin..bin + 15)?;
            good += s[2 * tone];
            total += (0..8).map(|k| s[2 * k]).sum::<f32>();
            count += 1;
        }
    }
    if count < 14 || total <= 0. || !total.is_finite() {
        return None;
    }
    let score = good / total * (count as f32 / 21.).sqrt();
    // The mixer works on multiples of 1/16 Hz. Preserve the graph seed's
    // finer time coordinate for the coherent local alignment below.
    Some(Peak {
        origin: 0.,
        f: ((frequency * 16.).round_ties_even() / 16.) as f32,
        dt: dt as f32,
        score,
    })
}
fn in_band(c: &StreamDecodeConfig, f: f64, dt: f64) -> bool {
    (c.nfa..=c.nfb).contains(&f) && (-3.0..=3.5).contains(&dt)
}

fn centers(mut ranked: Vec<Peak>, blind: &[StreamDecodedMessage]) -> Vec<Peak> {
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut seeds = Vec::<Peak>::new();
    for p in ranked {
        if blind
            .iter()
            .any(|r| (r.freq - p.f as f64).abs() < 2.5 && (r.dt - p.dt as f64).abs() < 0.08)
            || seeds
                .iter()
                .any(|r| (r.f - p.f).abs() < 2.5 && (r.dt - p.dt).abs() < 0.08)
        {
            continue;
        }
        seeds.push(p)
    }
    seeds
}

impl super::super::Receiver {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn retry_positions(
        &self,
        audio: &[f32],
        time: &SlotTimestamp,
        config: &StreamDecodeConfig,
        deadline: Instant,
        coordinates: &[CandidateHint],
        blind: Vec<StreamDecodedMessage>,
        mut emit: impl FnMut(StreamDecodedMessage),
    ) -> serde_json::Value {
        let begin = Instant::now();
        let end = deadline.min(begin + TAIL);
        let mut report = Report {
            blind_rows: blind.len(),
            received: coordinates.len(),
            ..Report::default()
        };
        let result = retry(
            self.gate.as_ref().expect("validated gate adapter"),
            audio,
            time,
            config,
            end,
            coordinates,
            blind,
            &mut emit,
            &mut report,
        );
        report.limited = Instant::now() >= end;
        report.elapsed_ms = begin.elapsed().as_secs_f64() * 1000.;
        report.error = result.err();
        serde_json::to_value(report).expect("finite tail timing")
    }
}

#[allow(clippy::too_many_arguments)]
fn retry(
    net: &Receiver,
    audio: &[f32],
    time: &SlotTimestamp,
    config: &StreamDecodeConfig,
    end: Instant,
    coordinates: &[CandidateHint],
    blind: Vec<StreamDecodedMessage>,
    emit: &mut dyn FnMut(StreamDecodedMessage),
    stats: &mut Report,
) -> Result<(), String> {
    if Instant::now() >= end || coordinates.is_empty() {
        return Ok(());
    }
    if audio.len() != 180_000 || audio.iter().any(|x| !x.is_finite()) {
        return Err("P4 requires one finite N50 frame".into());
    }
    let Some(screen) = &net.screen else {
        return Err("P4 screener unavailable".into());
    };
    let private = audio.to_vec();
    let spectrum = signal::spectra(&private);
    let ranked = coordinates
        .iter()
        .filter(|p| in_band(config, p.frequency, p.dt))
        .filter_map(|p| support(&spectrum, p.frequency, p.dt))
        .collect::<Vec<_>>();
    stats.valid = ranked.len();
    let mut seeds = centers(ranked, &blind);
    stats.groups = seeds.len();
    seeds.truncate(CENTERS);
    stats.seeds = seeds.len();
    if seeds.is_empty() || Instant::now() >= end {
        return Ok(());
    }
    let stable = Search::new(&private);
    let signal = aligned::Search::from_stable(&stable);
    let view = ReadOnly {
        memory: &net.memory,
        time,
        config,
    };
    let mut hits = blind
        .into_iter()
        .map(|row| Observation { row, direct: false })
        .collect::<Vec<_>>();
    for group in seeds.chunks(BATCH) {
        if Instant::now() >= end {
            break;
        }
        let peaks = net.dsp.install(|| {
            group
                .par_iter()
                .map(|&p| (net.recipe.front.realign)(&signal, p)[0])
                .collect::<Vec<_>>()
        });
        let peaks = peaks
            .into_iter()
            .filter(|p| p.score > 0. && in_band(config, p.f.into(), p.dt.into()))
            .collect::<Vec<_>>();
        stats.aligned += peaks.len();
        if peaks.is_empty() || Instant::now() >= end {
            continue;
        }
        let features = net
            .dsp
            .install(|| {
                peaks
                    .par_iter()
                    .map(|&p| {
                        let mut x = Vec::with_capacity(FEATURES);
                        (net.recipe.front.alternate)(&signal, p, &mut x, true);
                        x
                    })
                    .collect::<Vec<_>>()
            })
            .concat();
        if Instant::now() >= end {
            break;
        }
        let scores = (net.recipe.ports.infer)(screen, &net.options, &features, 1)?;
        stats.screened += peaks.len();
        let mut kept = Vec::new();
        let mut xs = Vec::new();
        for ((p, x), score) in peaks
            .into_iter()
            .zip(features.as_chunks::<FEATURES>().0)
            .zip(scores)
        {
            if score >= 69. {
                continue;
            }
            kept.push(p);
            xs.extend_from_slice(x);
        }
        if kept.is_empty() || Instant::now() >= end {
            continue;
        }
        let ys = (net.recipe.ports.infer)(
            net.model.as_deref().ok_or("Gate inference disabled")?,
            &net.options,
            &xs,
            174,
        )?;
        stats.inferred += kept.len();
        if Instant::now() >= end {
            break;
        }
        let answers = net.dsp.install(|| {
            kept.par_iter()
                .zip(ys.par_chunks_exact(174))
                .map(|(&p, y)| {
                    let ee = fec::errors(y);
                    net.recipe
                        .primary
                        .decode(&net.recipe.ports, p, y, ee, &view, "q_scan")
                        .map(|(m, t, _, _)| (m, t))
                        .or_else(|| {
                            if ee >= 48. {
                                return None;
                            }
                            net.recipe
                                .recovery
                                .decode(&net.recipe.ports, p, y, ee, &view, "q_scan")
                                .map(|(m, t, _, _)| (m, t))
                                .or_else(|| {
                                    (ee < 28.)
                                        .then(|| net.recipe.deep.and_then(|run| run(y)))
                                        .flatten()
                                })
                        })
                })
                .collect::<Vec<_>>()
        });
        for ((p, x), answer) in kept
            .into_iter()
            .zip(xs.as_chunks::<FEATURES>().0)
            .zip(answers)
        {
            if Instant::now() >= end {
                break;
            }
            let Some((msg, tones)) = answer else { continue };
            stats.decoded += 1;
            let before = hits.len();
            (net.recipe.publish)(&mut hits, emit, p, x, msg, tones);
            if hits.len() > before {
                stats.extra_rows += 1
            } else {
                stats.duplicates += 1
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod b10_hints {
    use super::*;
    #[test]
    fn clip_and_deduplicate_coordinates_by_local_power() {
        let mut spectrum = vec![vec![0.; 48]; 313];
        for base in [0, 36, 72] {
            for (i, k) in [3, 1, 4, 0, 6, 5, 2].into_iter().enumerate() {
                spectrum[(base + i) * 4][20 + 2 * k] = 1.;
            }
        }
        let peak = support(&spectrum, 62.5, -0.5).unwrap();
        assert_eq!(peak.score, 1.);
        let ranked = centers(
            vec![Peak { score: 0.2, ..peak }, peak, Peak { dt: 0., ..peak }],
            &[],
        );
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].score, 1.);
        assert!(support(&spectrum, 3000., -0.5).is_none());
        assert!(support(&spectrum, 62.5, 2.).is_none());
        let c = StreamDecodeConfig::default();
        assert!(!in_band(&c, f64::NAN, 0.));
        assert!(!in_band(&c, 1000., f64::INFINITY));
    }
}

// B11: private child of neural::gate. As in ft8rs 7271a73 gate/recover.rs,
// use the underlying neural/channel.rs BP, then second-order OSD on the
// observation and two BP snapshots when the expected errors allow it.
// No history, AP, replacement by another decoder or message-level recovery.
// Common CRC, re-encoding, protocol and waveform gates live in graph::soft.
fn nn_blind(y: &[f32; 174]) -> Option<[u8; 174]> {
    let ee = fec::errors(y);
    if ee >= 86.9 {
        return None;
    }
    let mut snapshots = [[0.; 174]; 2];
    let acceptable = |w: &[u8; 174]| {
        w.iter()
            .zip(y)
            .filter(|(b, x)| (**b == 1) != (**x > 0.))
            .count()
            <= 40
    };
    if let Some(bits) = crate::native::fec::nn_bp(y, Some(&mut snapshots)).filter(acceptable) {
        return Some(bits);
    }
    if ee < 40. {
        for input in [y, &snapshots[0], &snapshots[1]] {
            if let Some(bits) = crate::native::fec::nn_osd(input, 2)
                .map(|(w, _)| w)
                .filter(acceptable)
            {
                return Some(bits);
            }
        }
    }
    None
}

use crate::decode::experiment::receiver::route_b::graph::soft;
use serde_json::{json, Value};

#[path = "../soft/capture.rs"]
mod capture;
pub(super) use capture::Capture;

impl super::super::Receiver {
    /// Arm just this slot in the experimental CrossFec task. Disabled paths
    /// store None. The gate moves the observation buffer into its own Slot.
    pub(crate) fn enable_soft_audit(&mut self) {
        if let Some(g) = self.gate.as_mut() {
            g.capture = Some(Box::default());
        }
    }

    /// The buffer is consumed only after both original receivers finish.
    /// There is no callback, history or SIC channel. A single deadline covers
    /// the original NN and all three diagnostic coordinate sources.
    pub(crate) fn soft_audit(
        &mut self,
        audio: &[f32],
        config: &StreamDecodeConfig,
        coordinates: &[CandidateHint],
        deadline: Instant,
        plan: crate::plan::Plan,
    ) -> Value {
        let begin = Instant::now();
        let Some(tap) = self.gate.as_mut().and_then(|g| g.capture.take()) else {
            return json!({"error":"no gate capture"});
        };
        if !plan.runtime.cross_fec {
            return json!({"error":"capture without CrossFec"});
        }
        let mut report = json!({
            "received":coordinates.len(), "valid":0, "groups":0, "seeds":0,
            "aligned":0, "screened":0, "inferred":0, "limited":false, "unprocessed":0, "unpaired":0, "candidates":[], "error":null,
            "raw_search_reused":tap.raw.is_some(),
            "blind":{"single":{"received":tap.single.len(),"candidates":[]},
                     "wide":{"received":tap.wide.len(),"candidates":[]}},
            "bits":174, "positive":1, "order":"codeword", "ap":false,
            "audit_only":true, "delivery":false, "independent_evidence":false,
            "consumers":{"plus":"f64","jtdx":"f32","nn":"f32"}
        });
        let result = audit_vectors(
            self.gate.as_ref().expect("validated gate adapter"),
            audio,
            config,
            coordinates,
            deadline,
            plan,
            *tap,
            &mut report,
        );
        if let Err(error) = result {
            report["error"] = json!(error);
        }
        report["elapsed_ms"] = json!(begin.elapsed().as_secs_f64() * 1000.);
        report
    }
}

// No LLR ranking or re-screening on the reverse path. Retain the original
// order within each stage, dropping only positions outside the graph domain.
struct BlindRows {
    pending: std::vec::IntoIter<soft::Observation>,
    valid: usize,
    rows: Vec<Value>,
}
impl BlindRows {
    fn new(mut all: Vec<soft::Observation>) -> Self {
        all.retain(|p| (200.0..=3000.).contains(&p.f) && p.dt.abs() < 3.5);
        Self {
            valid: all.len(),
            pending: all.into_iter(),
            rows: Vec::new(),
        }
    }
    fn next_batch(&mut self, compare: &mut impl FnMut(soft::Observation) -> Option<Value>) -> bool {
        for p in self.pending.by_ref().take(BATCH) {
            let Some(row) = compare(p) else {
                return false;
            };
            self.rows.push(row);
        }
        true
    }
    fn finish(self, out: &mut Value) {
        out["valid"] = json!(self.valid);
        out["unpaired"] = json!(self.valid - self.rows.len());
        out["candidates"] = Value::Array(self.rows);
    }
}

// Use the P4 Costas rank and v5 screen for graph seeds, retaining blind
// hits as controls. Reverse probes reuse the original raw single and wide
// vectors including failures. Restrict comparison to equal input cohorts.
#[allow(clippy::too_many_arguments)]
fn audit_vectors(
    net: &Receiver,
    audio: &[f32],
    config: &StreamDecodeConfig,
    coordinates: &[CandidateHint],
    deadline: Instant,
    plan: crate::plan::Plan,
    tap: Capture,
    report: &mut Value,
) -> Result<(), String> {
    let mut single = BlindRows::new(tap.single);
    let mut wide = BlindRows::new(tap.wide);
    if Instant::now() >= deadline {
        report["limited"] = json!(true);
        report["unranked"] = json!(coordinates.len());
        single.finish(&mut report["blind"]["single"]);
        wide.finish(&mut report["blind"]["wide"]);
        return Ok(());
    }
    if audio.len() != 180_000 || audio.iter().any(|x| !x.is_finite()) {
        return Err("B11 requires one finite N50 frame".into());
    }
    let screen = net.screen.as_ref().ok_or("B11 screener unavailable")?;
    let private = audio.to_vec();
    // The first pass was already transformed. The unmodified gate no
    // longer needs this immutable bank after finishing alternate search.
    let (stable, spectrum) = tap.raw.ok_or("missing gate pass zero")?;
    let ranked = coordinates
        .iter()
        .enumerate()
        .filter(|(_, c)| in_band(config, c.frequency, c.dt))
        .filter_map(|(i, c)| Some((i, support(&spectrum, c.frequency, c.dt)?)))
        .collect::<Vec<_>>();
    report["valid"] = json!(ranked.len());
    let mut seeds = centers(ranked.iter().map(|&(_, p)| p).collect(), &[]);
    report["groups"] = json!(seeds.len());
    seeds.truncate(CENTERS);
    report["seeds"] = json!(seeds.len());
    let signal = aligned::Search::from_stable(&stable);
    let waveform = soft::Waveform::new(&private);
    let mut compare = waveform.comparator(nn_blind, deadline, plan);
    let mut rows = Vec::new();
    let mut aligned_count = 0;
    let mut inferred = 0;
    let mut processed = 0;
    let mut batches = seeds.chunks(BATCH);
    'batches: while batches.len() != 0 || single.pending.len() + wide.pending.len() != 0 {
        if Instant::now() >= deadline
            || !single.next_batch(&mut compare)
            || !wide.next_batch(&mut compare)
        {
            break;
        }
        let Some(group) = batches.next() else {
            continue;
        };
        let mut peaks = Vec::new();
        let mut features = Vec::new();
        for &seed in group {
            let peak = (net.recipe.front.realign)(&signal, seed)[0];
            let (f, dt) = (f64::from(peak.f), f64::from(peak.dt));
            if !(peak.score > 0.
                && in_band(config, f, dt)
                && (200.0..=3000.).contains(&f)
                && dt.abs() < 3.5)
            {
                continue;
            }
            // A tied peak keeps the first source, exactly as the stable sort
            // and center suppression above. Never send rank or source to NN.
            let hint = ranked
                .iter()
                .find(|(_, p)| {
                    p.f.to_bits() == seed.f.to_bits()
                        && p.dt.to_bits() == seed.dt.to_bits()
                        && p.score.to_bits() == seed.score.to_bits()
                })
                .expect("center retained from ranked coordinates")
                .0;
            (net.recipe.front.alternate)(&signal, peak, &mut features, true);
            peaks.push((hint, peak));
        }
        if Instant::now() >= deadline {
            break;
        }
        if peaks.is_empty() {
            processed += group.len();
            continue;
        }
        aligned_count += peaks.len();
        let scores = (net.recipe.ports.infer)(screen, &net.options, &features, 1)?;
        let mut kept = Vec::new();
        let mut xs = Vec::new();
        for ((item, x), score) in peaks
            .into_iter()
            .zip(features.as_chunks::<FEATURES>().0)
            .zip(scores)
        {
            if score < 69. {
                kept.push(item);
                xs.extend_from_slice(x);
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        processed += group.len();
        if kept.is_empty() {
            continue;
        }
        inferred += kept.len();
        let ys = (net.recipe.ports.infer)(
            net.model.as_deref().ok_or("Gate inference disabled")?,
            &net.options,
            &xs,
            174,
        )?;
        for ((hint, p), y) in kept.into_iter().zip(ys.as_chunks::<174>().0) {
            let original = coordinates[hint];
            let Some(row) = compare(soft::Observation {
                hint,
                seed_f: Some(original.frequency),
                seed_dt: Some(original.dt),
                f: p.f.into(),
                dt: p.dt.into(),
                score: p.score,
                llr: *y,
            }) else {
                break 'batches;
            };
            rows.push(row);
        }
    }
    report["aligned"] = json!(aligned_count);
    report["screened"] = json!(aligned_count);
    report["inferred"] = json!(inferred);
    report["unpaired"] = json!(inferred - rows.len());
    report["unprocessed"] = json!(seeds.len() - processed);
    report["limited"] = json!(
        inferred != rows.len()
            || processed != seeds.len()
            || single.valid != single.rows.len()
            || wide.valid != wide.rows.len()
    );
    single.finish(&mut report["blind"]["single"]);
    wide.finish(&mut report["blind"]["wide"]);
    report["candidates"] = Value::Array(rows);
    Ok(())
}

#[cfg(test)]
mod b11_neural {
    use super::*;
    use crate::decode::{encode174_91::encode174_91, packjt77::pack77};

    #[test]
    fn b11_capture_is_raw_only_and_order_preserving() {
        let mut tap = Capture::default();
        let p = Peak {
            f: 1200.,
            dt: 0.,
            score: 1.,
            origin: 0.,
        };
        let y: [f32; 348] = std::array::from_fn(|i| if i == 0 { -0. } else { i as f32 });
        for stage in [
            "alternate",
            "sic1",
            "sic2",
            "sic3",
            "cochannel",
            "refine",
            "revisit",
            "repeat",
        ] {
            tap.record(stage, &[p, p], &y, &[1, 3]);
        }
        assert!(tap.single.is_empty() && tap.wide.is_empty());
        for stage in ["single", "wide"] {
            tap.record(stage, &[p, p], &y, &[1, 3]);
        }
        for rows in [&tap.single, &tap.wide] {
            assert_eq!(rows.iter().map(|r| r.hint).collect::<Vec<_>>(), [1, 3]);
            for (j, v) in rows.iter().flat_map(|r| r.llr).enumerate() {
                assert_eq!(v.to_bits(), y[j].to_bits());
            }
        }
    }

    #[test]
    fn b11_no_priors_or_model_needed_for_nn_channel() {
        let word = encode174_91(&pack77("CQ K1ABC FN42"));
        let y = std::array::from_fn(|i| if word[i] == 1 { 8. } else { -8. });
        assert_eq!(nn_blind(&y).unwrap().as_slice(), word.as_slice());
        assert_eq!(nn_blind(&[0.; 174]), None);
    }
}

#[path = "../v5/mod.rs"]
mod mapper;
